import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../api";
import { ConnectAiEntry } from "./ConnectAiEntry";
import { McpPreferences, REVOKE_QUESTION, REVOKED, type PreferencesApi } from "./McpPreferences";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function fakes(over: { learning?: boolean; routines?: boolean } = {}) {
  const api = {
    habits: vi.fn(async () => ({ learning: over.learning ?? true, setups: 0, habits: [] })),
    routines: vi.fn(async () => ({ global: over.routines ?? true, groups: [], routines: [] })),
    setLearning: vi.fn(async (enabled: boolean) => ({ learning: enabled })),
    setRoutinesGlobal: vi.fn(async (enabled: boolean) => ({ global: enabled })),
    revokeAll: vi.fn(async () => ({ revoked: 2 })),
  } satisfies PreferencesApi;
  return api;
}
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
    expect(box).toHaveTextContent("stays on this computer and is never sent anywhere");
    expect(box).toHaveTextContent("When off, saved routines always wait for you.");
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
    expect(REVOKE_QUESTION).toBe("This disconnects every AI that was connected to StagePilot. They stop working at once. Copy a new prompt to connect one again.");
    expect(within(question).getAllByRole("button").map((b) => b.textContent)).toEqual(["Cancel", "Revoke MCP Access"]);
    expect(api.revokeAll).not.toHaveBeenCalled();
    fireEvent.click(within(question).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("group", { name: "Confirm revoke MCP access" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Revoke MCP Access" })).toBeInTheDocument();
    expect(api.revokeAll).not.toHaveBeenCalled();
  });

  it("confirming calls the new route exactly once (even on a double click) and says All MCP access was revoked.", async () => {
    const api = fakes();
    let release: () => void = () => undefined;
    api.revokeAll.mockImplementation(() => new Promise((resolve) => { release = () => resolve({ revoked: 2 }); }));
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    const confirm = within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    await act(async () => { release(); await Promise.resolve(); });
    expect(await screen.findByRole("status")).toHaveTextContent(REVOKED);
    expect(REVOKED).toBe("All MCP access was revoked.");
    expect(api.revokeAll).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("group", { name: "Confirm revoke MCP access" })).not.toBeInTheDocument();
    // Nothing else was touched.
    expect(api.setLearning).not.toHaveBeenCalled();
    expect(api.setRoutinesGlobal).not.toHaveBeenCalled();
  });

  it("shows the server's words when the revoke fails, keeps the question open, and a second try works", async () => {
    const api = fakes();
    api.revokeAll.mockRejectedValueOnce(new ApiError("StagePilot could not reach its access store. Nothing was revoked.", 503));
    render(<McpPreferences api={api} />);
    await waitFor(() => expect(learning()).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke MCP Access" }));
    const confirm = () => within(screen.getByRole("group", { name: "Confirm revoke MCP access" })).getByRole("button", { name: "Revoke MCP Access" });
    fireEvent.click(confirm());
    expect(await screen.findByRole("alert")).toHaveTextContent("StagePilot could not reach its access store. Nothing was revoked.");
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    fireEvent.click(confirm());
    expect(await screen.findByRole("status")).toHaveTextContent(REVOKED);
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
