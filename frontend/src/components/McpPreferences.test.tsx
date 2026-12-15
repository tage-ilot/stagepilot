import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../api";
import { ConnectAiEntry } from "./ConnectAiEntry";
import { McpPreferences, REVOKE_QUESTION, REVOKED, REVOKED_AND_COPIED, type PreferencesApi } from "./McpPreferences";
import { connectPrompt } from "../connectAiPrompt";
import { LOCAL_MCP_ADDRESS } from "../localMcpAddress";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function fakes(over: { learning?: boolean; routines?: boolean } = {}) {
  const api = {
    habits: vi.fn(async () => ({ learning: over.learning ?? true, setups: 0, habits: [] })),
    routines: vi.fn(async () => ({ global: over.routines ?? true, groups: [], routines: [] })),
    setLearning: vi.fn(async (enabled: boolean) => ({ learning: enabled })),
    setRoutinesGlobal: vi.fn(async (enabled: boolean) => ({ global: enabled })),
    revokeAll: vi.fn<(remoteOk?: boolean) => Promise<{ revoked: number; id: number; secret: string }>>(async () => ({ revoked: 2, id: 31, secret: SECRET })),
  } satisfies PreferencesApi;
  return api;
}
const SECRET = "spa_" + "R".repeat(43);
const learning = () => screen.getByRole("switch", { name: "Allow persistent local context" });
const routines = () => screen.getByRole("switch", { name: "Allow agentic routines" });

describe("MCP Preferences", () => {
  it("holds exactly three controls and nothing else, with the exact words", async () => {
    const api = fakes();
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    const box = screen.getByTestId("mcp-preferences");
    expect(within(box).getAllByRole("button").map((b) => b.textContent)).toEqual(["Revoke MCP Access"]);
    expect(within(box).getAllByRole("switch").map((s) => s.closest("label")?.textContent)).toEqual(["Allow persistent local context", "Allow agentic routines"]);
    expect(within(box).queryAllByRole("textbox")).toEqual([]);
    expect(within(box).queryByRole("button", { name: /save/i })).not.toBeInTheDocument();
    expect(box.textContent).toBe("Allow persistent local contextAllow agentic routinesRevoke MCP Access");
    const order = within(box).getAllByRole("button").concat(within(box).getAllByRole("switch"));
    expect(within(box).getAllByRole("switch")[1]!.compareDocumentPosition(within(box).getByRole("button", { name: "Revoke MCP Access" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(order.length).toBe(3);
  });

  it("reads each switch's value when it opens", async () => {
    const api = fakes({ learning: false, routines: true });
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    expect(learning()).not.toBeChecked();
    expect(routines()).toBeChecked();
    expect(api.habits).toHaveBeenCalledTimes(1);
    expect(api.routines).toHaveBeenCalledTimes(1);
  });

  it("saves the learning switch and the routines switch on toggle through their own routes, with no Save button", async () => {
    const api = fakes();
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(learning());
    await waitFor(() => expect(learning()).not.toBeChecked());
    expect(api.setLearning).toHaveBeenCalledExactlyOnceWith(false);
    await waitFor(() => expect(routines()).toBeEnabled());
    fireEvent.click(routines());
    await waitFor(() => expect(routines()).not.toBeChecked());
    expect(api.setRoutinesGlobal).toHaveBeenCalledExactlyOnceWith(false);
    expect(api.revokeAll).not.toHaveBeenCalled();
  });

  it("a double click on a switch saves once", async () => {
    const api = fakes();
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(routines()).toBeEnabled());
    fireEvent.click(routines());
    fireEvent.click(routines());
    await waitFor(() => expect(routines()).not.toBeChecked());
    expect(api.setRoutinesGlobal).toHaveBeenCalledTimes(1);
  });

  it("shows the server's words when a switch cannot be saved, and the switch stays where it was", async () => {
    const api = fakes();
    api.setLearning.mockRejectedValue(new ApiError("StagePilot could not save that. Try again in a moment.", 503));
    api.setRoutinesGlobal.mockRejectedValue(new TypeError("network down"));
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(learning());
    expect(await screen.findByRole("alert")).toHaveTextContent("StagePilot could not save that. Try again in a moment.");
    expect(learning()).toBeChecked();
    await waitFor(() => expect(routines()).toBeEnabled());
    fireEvent.click(routines());
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Couldn't change that. Try again."));
    expect(routines()).toBeChecked();
  });

  it("says plainly when it cannot read the values, keeps the switches off and offers Try again", async () => {
    const api = fakes();
    api.habits.mockRejectedValueOnce(new ApiError("StagePilot could not read its access store.", 503));
    render(<McpPreferences api={api} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("StagePilot could not read its access store.");
    expect(learning()).toBeDisabled();
    expect(routines()).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(learning()).toBeEnabled());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("Revoke MCP Access asks first with the plain question, and Cancel changes nothing", async () => {
    const api = fakes();
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    const question = screen.getByRole("group", { name: "Confirm revoke MCP access" });
    expect(question).toHaveTextContent(REVOKE_QUESTION);
    expect(REVOKE_QUESTION).toBe("This disconnects every AI that was connected to StagePilot, and makes a new access code. The old ones stop working at once. The new prompt is copied for you.");
    expect(within(question).getAllByRole("button").map((b) => b.textContent)).toEqual(["Cancel", "Revoke MCP Access"]);
    expect(api.revokeAll).not.toHaveBeenCalled();
    fireEvent.click(within(question).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("group", { name: "Confirm revoke MCP access" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Revoke MCP Access" })).toBeInTheDocument();
    expect(api.revokeAll).not.toHaveBeenCalled();
  });

  it("confirming calls the route exactly once (even on a double click), copies the NEW prompt and says so", async () => {
    const api = fakes();
    const writeText = vi.fn<(text: string) => Promise<void>>(async () => undefined);
    let release: (made: { revoked: number; id: number; secret: string }) => void = () => undefined;
    api.revokeAll.mockImplementation(() => new Promise((resolve) => { release = resolve; }));
    render(<McpPreferences api={api} writeText={writeText} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    const confirm = within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    await act(async () => { release({ revoked: 2, id: 31, secret: SECRET }); await Promise.resolve(); });
    expect(await screen.findByRole("status")).toHaveTextContent(REVOKED_AND_COPIED);
    expect(REVOKED_AND_COPIED).toBe("All MCP access was revoked. A new prompt was copied: paste it into your AI.");
    expect(REVOKED).toBe("All MCP access was revoked.");
    expect(api.revokeAll).toHaveBeenCalledExactlyOnceWith(false);
    // The prompt on the clipboard is the same one Copy prompt makes, around the NEW code.
    expect(writeText).toHaveBeenCalledExactlyOnceWith(connectPrompt(LOCAL_MCP_ADDRESS, SECRET));
    expect(screen.queryByRole("group", { name: "Confirm revoke MCP access" })).not.toBeInTheDocument();
    // Nothing else was touched.
    expect(api.setLearning).not.toHaveBeenCalled();
    expect(api.setRoutinesGlobal).not.toHaveBeenCalled();
    // The code is nowhere on the page, in storage or in the console.
    expect(document.body.innerHTML).not.toContain(SECRET);
    expect(JSON.stringify({ ...localStorage })).not.toContain(SECRET);
    expect(JSON.stringify({ ...sessionStorage })).not.toContain(SECRET);
  });

  it("asks for an internet-capable access only when Remote Access is on, has an address and the web switch is on, and uses that address", async () => {
    const remote = { on: true, url: "https://stagepilot-demo.example.test" };
    for (const [web, internet] of [[{ enabled: true, remote_enabled: true }, true], [{ enabled: false, remote_enabled: true }, false], [{ enabled: true, remote_enabled: false }, false]] as const) {
      const api = fakes();
      const writeText = vi.fn<(text: string) => Promise<void>>(async () => undefined);
      const webApi = { oauth: vi.fn(async () => ({ ...web, redirect_allow: [], clients: 0, pending_requests: 0, connections: 0 })) };
      render(<McpPreferences api={api} remote={remote} webApi={webApi} writeText={writeText} />);
      await waitFor(() => expect(learning()).toBeEnabled());
      fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
      fireEvent.click(within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" }));
      await waitFor(() => expect(writeText).toHaveBeenCalled());
      expect(api.revokeAll).toHaveBeenCalledExactlyOnceWith(internet);
      expect(writeText).toHaveBeenCalledExactlyOnceWith(connectPrompt(internet ? "https://stagepilot-demo.example.test/mcp" : LOCAL_MCP_ADDRESS, SECRET));
      cleanup();
    }
    // Remote Access off: the web switch is never even asked.
    const api = fakes();
    const webApi = { oauth: vi.fn() };
    render(<McpPreferences api={api} remote={{ on: false, url: null }} webApi={webApi} writeText={async () => undefined} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    fireEvent.click(within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" }));
    await screen.findByRole("status");
    expect(webApi.oauth).not.toHaveBeenCalled();
    expect(api.revokeAll).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("when the browser refuses the clipboard the new prompt is shown ONCE in the by-hand box, and Hide prompt clears it", async () => {
    const api = fakes();
    const writeText = vi.fn<(text: string) => Promise<void>>(async () => { throw new Error("blocked"); });
    render(<McpPreferences api={api} writeText={writeText} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    fireEvent.click(within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" }));
    const box = await screen.findByTestId("prompt-by-hand");
    expect((box as HTMLTextAreaElement).value).toBe(connectPrompt(LOCAL_MCP_ADDRESS, SECRET));
    expect(screen.getByRole("status")).toHaveTextContent(REVOKED);
    expect(screen.getByRole("status")).not.toHaveTextContent("was copied");
    expect(JSON.stringify({ ...localStorage })).not.toContain(SECRET);
    fireEvent.click(screen.getByRole("button", { name: "Hide prompt" }));
    expect(screen.queryByTestId("prompt-by-hand")).not.toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(SECRET);
  });

  it("never logs the new code to the console", async () => {
    const spies = (["log", "info", "warn", "error", "debug"] as const).map((name) => vi.spyOn(console, name).mockImplementation(() => undefined));
    const api = fakes();
    render(<McpPreferences api={api} writeText={async () => { throw new Error("blocked"); }} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    fireEvent.click(within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" }));
    await screen.findByTestId("prompt-by-hand");
    for (const spy of spies) expect(JSON.stringify(spy.mock.calls)).not.toContain(SECRET);
  });

  it("shows the server's words when the revoke fails, keeps the question open, and a second try works", async () => {
    const api = fakes();
    api.revokeAll.mockRejectedValueOnce(new ApiError("StagePilot could not reach its access store. Nothing was revoked.", 503));
    const writeText = vi.fn<(text: string) => Promise<void>>(async () => undefined);
    render(<McpPreferences api={api} writeText={writeText} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    const confirm = () => within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" });
    fireEvent.click(confirm());
    expect(await screen.findByRole("alert")).toHaveTextContent("StagePilot could not reach its access store. Nothing was revoked.");
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(writeText).not.toHaveBeenCalled();
    // Nothing was copied after a refusal, and the question stays for a second try.
    fireEvent.click(confirm());
    expect(await screen.findByRole("status")).toHaveTextContent(REVOKED_AND_COPIED);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(api.revokeAll).toHaveBeenCalledTimes(2);
  });

  it("gives the sign-in words for a refused session, never the raw status", async () => {
    const api = fakes();
    api.revokeAll.mockRejectedValue(new ApiError("Forbidden", 403));
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    fireEvent.click(within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Open the StagePilot app or sign in with the dashboard PIN");
  });
});

describe("the MCP Preferences fold", () => {
  it("is closed by default, mounts nothing until opened, and asks nothing while closed", async () => {
    const api = fakes();
    render(<ConnectAiEntry preferencesApi={api} />);
    const fold = screen.getByRole("button", { name: "MCP Preferences" });
    expect(fold).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("mcp-preferences")).not.toBeInTheDocument();
    expect(api.habits).not.toHaveBeenCalled();
    fireEvent.click(fold);
    expect(await screen.findByTestId("mcp-preferences")).toBeInTheDocument();
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(fold);
    expect(screen.queryByTestId("mcp-preferences")).not.toBeInTheDocument();
  });
});
