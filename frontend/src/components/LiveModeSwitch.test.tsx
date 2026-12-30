import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { getLiveMode, setLiveMode } from "../api";
import { LIVE_MODE_REFRESH_MS, useLiveMode, type LiveModeController } from "../hooks/useLiveMode";
import type { LiveModeStatus } from "../liveMode";
import { LiveModeSwitch } from "./LiveModeSwitch";

vi.mock("../api", async (original) => ({ ...(await original<typeof import("../api")>()), getLiveMode: vi.fn(), setLiveMode: vi.fn() }));

const OFF: LiveModeStatus = { enabled: false, state: "off", text: "", notes: [] };
const READY: LiveModeStatus = { enabled: true, state: "ready", text: "Ready: 4 songs in ProPresenter.", notes: [] };
const controller = (over: Partial<LiveModeController> = {}): LiveModeController => ({ status: OFF, error: null, pending: false, setEnabled: vi.fn(), ...over });
const LABEL = "Live mode (follow updates from the Multitracks in real-time)";

describe("the Live mode switch", () => {
  it("has exactly the words the owner chose, is off at first and says nothing under it", () => {
    const live = controller();
    render(<LiveModeSwitch live={live} />);
    const toggle = screen.getByRole("switch", { name: LABEL });
    expect(toggle).not.toBeChecked();
    expect(screen.queryByTestId("live-mode-line")).toBeNull();
    fireEvent.click(toggle);
    expect(live.setEnabled).toHaveBeenCalledWith(true);
  });

  it("shows what it does in one line, and what needs a person under it", () => {
    const view = render(<LiveModeSwitch live={controller({ status: READY })} />);
    expect(screen.getByRole("status")).toHaveTextContent("Ready: 4 songs in ProPresenter.");
    expect(screen.queryByTestId("live-mode-notes")).toBeNull();
    view.rerender(<LiveModeSwitch live={controller({ status: { ...READY, state: "needs_person", notes: ["First.", "Second."] } })} />);
    expect(screen.getByTestId("live-mode-notes").querySelectorAll("li")).toHaveLength(2);
  });

  it("cannot be pressed before its state is known or while it is saved", () => {
    const view = render(<LiveModeSwitch live={controller({ status: null })} />);
    expect(screen.getByRole("switch")).toBeDisabled();
    view.rerender(<LiveModeSwitch live={controller({ pending: true })} />);
    expect(screen.getByRole("switch")).toBeDisabled();
  });
});

describe("useLiveMode", () => {
  beforeEach(() => { vi.mocked(getLiveMode).mockReset().mockResolvedValue(OFF); vi.mocked(setLiveMode).mockReset(); });
  afterEach(() => { vi.useRealTimers(); });

  it("reads only while the page is open and may be configured", async () => {
    renderHook(() => useLiveMode(true, false));
    renderHook(() => useLiveMode(false, true));
    expect(getLiveMode).not.toHaveBeenCalled();
    const { result } = renderHook(() => useLiveMode(true, true));
    await waitFor(() => expect(result.current.status).toEqual(OFF));
  });

  it("saves through its own route and then keeps the line fresh", async () => {
    vi.useFakeTimers();
    vi.mocked(setLiveMode).mockResolvedValue(READY);
    const { result } = renderHook(() => useLiveMode(true, true));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    vi.mocked(getLiveMode).mockResolvedValue({ ...READY, text: "Adding 2 of 4 to ProPresenter.", state: "working" });
    await act(async () => { result.current.setEnabled(true); await vi.advanceTimersByTimeAsync(0); });
    expect(setLiveMode).toHaveBeenCalledWith(true);
    await act(async () => { await vi.advanceTimersByTimeAsync(LIVE_MODE_REFRESH_MS); });
    expect(result.current.status?.text).toBe("Adding 2 of 4 to ProPresenter.");
  });

  it("a save that fails says so and the switch keeps its saved state", async () => {
    vi.mocked(setLiveMode).mockRejectedValue(new Error("no"));
    const { result } = renderHook(() => useLiveMode(true, true));
    await waitFor(() => expect(result.current.status).toEqual(OFF));
    act(() => result.current.setEnabled(true));
    await waitFor(() => expect(result.current.error).not.toBeNull());
    expect(result.current.status?.enabled).toBe(false);
    expect(result.current.pending).toBe(false);
  });
});
