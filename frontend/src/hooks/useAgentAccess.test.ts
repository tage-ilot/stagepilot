import { act, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { agentAdmin } from "../api";
import { useAgentOverview } from "./useAgentAccess";

afterEach(() => { vi.restoreAllMocks(); vi.useRealTimers(); });

it("polls the dashboard count at 15 seconds only while visible and never for Remote access", async () => {
  vi.useFakeTimers();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const summary = vi.spyOn(agentAdmin, "summary").mockResolvedValue({ pending: 2, running: 0, paused: false, auto_unseen: 0 });
  vi.spyOn(agentAdmin, "tokens").mockResolvedValue([]);
  const { result, rerender } = renderHook((enabled) => useAgentOverview(enabled), { initialProps: false });
  expect(summary).not.toHaveBeenCalled();
  await act(async () => rerender(true));
  expect(result.current.summary?.pending).toBe(2);
  await act(async () => { await vi.advanceTimersByTimeAsync(14999); });
  expect(summary).toHaveBeenCalledTimes(1);
  await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  expect(summary).toHaveBeenCalledTimes(2);
  hidden.mockReturnValue(true);
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  await act(async () => { await vi.advanceTimersByTimeAsync(30000); });
  expect(summary).toHaveBeenCalledTimes(2);
  hidden.mockReturnValue(false);
  await act(async () => document.dispatchEvent(new Event("visibilitychange")));
  expect(summary).toHaveBeenCalledTimes(3);
});
