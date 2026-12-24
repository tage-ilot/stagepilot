import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../api";
import { AllowMcpActions, ALLOW_LABEL, type McpActionsApi } from "./AllowMcpActions";
import { ConnectAiEntry } from "./ConnectAiEntry";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function fakes(enabled = false) {
  return {
    mcpActions: vi.fn<(signal?: AbortSignal) => Promise<{ enabled: boolean }>>(async () => ({ enabled })),
    setMcpActions: vi.fn(async (next: boolean) => ({ enabled: next })),
  } satisfies McpActionsApi;
}
const control = () => screen.getByRole("switch", { name: ALLOW_LABEL });

describe("Allow MCP actions", () => {
  it("has the exact label and no description line", async () => {
    render(<AllowMcpActions api={fakes()} />);
    await waitFor(() => expect(control()).toBeEnabled());
    expect(ALLOW_LABEL).toBe("Allow MCP actions");
    const box = screen.getByTestId("allow-mcp-actions");
    expect(box.textContent).toBe(ALLOW_LABEL);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("is disabled until the saved value has been read, and then shows exactly that value (off by default)", async () => {
    let answer: (value: { enabled: boolean }) => void = () => undefined;
    const api = fakes();
    api.mcpActions.mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
    render(<AllowMcpActions api={api} />);
    expect(control()).toBeDisabled();
    expect(control()).not.toBeChecked();
    expect(control()).toHaveAttribute("aria-busy", "true");
    fireEvent.click(control());
    expect(api.setMcpActions).not.toHaveBeenCalled();
    await act(async () => { answer({ enabled: true }); await Promise.resolve(); });
    await waitFor(() => expect(control()).toBeEnabled());
    expect(control()).toBeChecked();
  });

  it("never shows a value it was not told: a switch that reads on is never drawn off first, and one that reads off is never drawn on", async () => {
    // While loading the control is disabled and unchecked with no thumb; the first state it can be in AFTER the read is the saved one.
    for (const saved of [true, false]) {
      const api = fakes(saved);
      const seen: boolean[] = [];
      const observer = new MutationObserver(() => { const s = screen.queryByRole("switch", { name: ALLOW_LABEL }) as HTMLInputElement | null; if (s && !s.disabled) seen.push(s.checked); });
      render(<AllowMcpActions api={api} />);
      observer.observe(document.body, { attributes: true, subtree: true, childList: true });
      await waitFor(() => expect(control()).toBeEnabled());
      observer.disconnect();
      expect(seen.every((checked) => checked === saved)).toBe(true);
      cleanup();
    }
  });

  it("saves on toggle through its own route and shows what the server said", async () => {
    const api = fakes(false);
    render(<AllowMcpActions api={api} />);
    await waitFor(() => expect(control()).toBeEnabled());
    fireEvent.click(control());
    await waitFor(() => expect(control()).toBeChecked());
    expect(api.setMcpActions).toHaveBeenCalledExactlyOnceWith(true);
    await waitFor(() => expect(control()).toBeEnabled());
    fireEvent.click(control());
    await waitFor(() => expect(control()).not.toBeChecked());
    expect(api.setMcpActions).toHaveBeenLastCalledWith(false);
  });

  it("shows Saving… and does not move until the server answers; a double click saves once", async () => {
    const api = fakes(false);
    let answer: (value: { enabled: boolean }) => void = () => undefined;
    api.setMcpActions.mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
    render(<AllowMcpActions api={api} />);
    await waitFor(() => expect(control()).toBeEnabled());
    fireEvent.click(control());
    fireEvent.click(control());
    expect(await screen.findByRole("status")).toHaveTextContent("Saving…");
    expect(control()).toBeDisabled();
    expect(control()).not.toBeChecked();
    await act(async () => { answer({ enabled: true }); await Promise.resolve(); });
    await waitFor(() => expect(control()).toBeChecked());
    expect(api.setMcpActions).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("shows the server's words when it cannot save, and the switch stays where it was", async () => {
    const api = fakes(false);
    api.setMcpActions.mockRejectedValueOnce(new ApiError("StagePilot could not save that. Try again in a moment.", 503));
    render(<AllowMcpActions api={api} />);
    await waitFor(() => expect(control()).toBeEnabled());
    fireEvent.click(control());
    expect(await screen.findByRole("alert")).toHaveTextContent("StagePilot could not save that. Try again in a moment.");
    expect(control()).not.toBeChecked();
    await waitFor(() => expect(control()).toBeEnabled());
    api.setMcpActions.mockRejectedValueOnce(new TypeError("network down"));
    fireEvent.click(control());
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Couldn't change that. Try again."));
    expect(control()).not.toBeChecked();
  });

  it("says plainly when it cannot read the value, stays disabled, and offers Try again", async () => {
    const api = fakes(true);
    api.mcpActions.mockRejectedValueOnce(new ApiError("StagePilot could not read its access store.", 503));
    render(<AllowMcpActions api={api} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("StagePilot could not read its access store.");
    expect(control()).toBeDisabled();
    expect(control()).not.toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(control()).toBeEnabled());
    expect(control()).toBeChecked();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("gives the sign-in words for a refused session, never the raw status", async () => {
    const api = fakes(false);
    api.setMcpActions.mockRejectedValueOnce(new ApiError("Forbidden", 403));
    render(<AllowMcpActions api={api} />);
    await waitFor(() => expect(control()).toBeEnabled());
    fireEvent.click(control());
    expect(await screen.findByRole("alert")).toHaveTextContent("Open the StagePilot app or sign in with the dashboard PIN");
  });

  it("sits in the Model context protocol access section, below Copy prompt and ABOVE the closed MCP Preferences fold", async () => {
    render(<ConnectAiEntry actionsApi={fakes()} defaultHarnessOpen />);
    const section = screen.getByTestId("connect-ai-line");
    const copy = screen.getByRole("button", { name: "Copy prompt" });
    await waitFor(() => expect(control()).toBeEnabled());
    const fold = screen.getByRole("button", { name: "MCP Preferences" });
    expect(section).toContainElement(control());
    expect(copy.compareDocumentPosition(control()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(control().compareDocumentPosition(fold) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(fold).toHaveAttribute("aria-expanded", "false");
  });

  it("draws one thin outline around the whole section: Copy prompt, the switch and the MCP Preferences fold", async () => {
    render(<ConnectAiEntry actionsApi={fakes()} defaultHarnessOpen />);
    const outline = screen.getByTestId("connect-ai-entry");
    expect(outline).toHaveClass("border", "border-edge", "rounded-ds-lg");
    expect(outline).toContainElement(screen.getByRole("button", { name: "Copy prompt" }));
    expect(outline).toContainElement(screen.getByRole("button", { name: "MCP Preferences" }));
    await waitFor(() => expect(control()).toBeEnabled());
    expect(outline).toContainElement(control());
  });
});
