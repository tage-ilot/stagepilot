import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as api from "../api";
import { playbackSettings } from "../test/playbackFixtures";
import { followStatus } from "../test/presenterFollowFixtures";
import type { SettingsResponse } from "../types";
import { FOLLOW_IDLE_REFRESH_MS, FOLLOW_REFRESH_MS, usePresenterFollow } from "./usePresenterFollow";

vi.mock("../api", () => ({ getPresenterFollowStatus: vi.fn(), presenterFollowTryAgain: vi.fn(), reimportFollowSong: vi.fn(), getSettings: vi.fn(), updateSettings: vi.fn() }));

const withFollow = (follow?: { enabled: boolean; offset_ms: number }): SettingsResponse => ({ ...playbackSettings, settings: { ...playbackSettings.settings, propresenter: { ...playbackSettings.settings.propresenter, ...(follow ? { presenter_follow: follow } : {}) } } });
const noop = () => undefined;

beforeEach(() => {
  vi.mocked(api.getPresenterFollowStatus).mockResolvedValue(followStatus());
  vi.mocked(api.getSettings).mockResolvedValue(withFollow());
  vi.mocked(api.updateSettings).mockImplementation(async (settings) => ({ ...playbackSettings, settings }));
});
afterEach(() => { vi.useRealTimers(); vi.clearAllMocks(); });

describe("usePresenterFollow", () => {
  it("asks nothing until a window that shows the answer is open and the person may configure", async () => {
    vi.useFakeTimers();
    renderHook(() => usePresenterFollow(false, true, null, noop));
    renderHook(() => usePresenterFollow(true, false, null, noop));
    await act(async () => { await vi.advanceTimersByTimeAsync(FOLLOW_IDLE_REFRESH_MS * 2); });
    expect(api.getPresenterFollowStatus).not.toHaveBeenCalled();
  });

  it("looks every 30 seconds while the switch is off and every 2 while it is on", async () => {
    vi.useFakeTimers();
    vi.mocked(api.getPresenterFollowStatus).mockResolvedValue(followStatus({ enabled: false }));
    const off = renderHook(() => usePresenterFollow(true, true, withFollow(), noop));
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    expect(api.getPresenterFollowStatus).toHaveBeenCalledTimes(1);
    expect(off.result.current.enabled).toBe(false);
    await act(async () => { await vi.advanceTimersByTimeAsync(FOLLOW_REFRESH_MS * 3); });
    expect(api.getPresenterFollowStatus).toHaveBeenCalledTimes(1);
    off.unmount();
    vi.mocked(api.getPresenterFollowStatus).mockClear();
    vi.mocked(api.getPresenterFollowStatus).mockResolvedValue(followStatus({ offset_ms: 150 }));
    const on = renderHook(() => usePresenterFollow(true, true, withFollow({ enabled: true, offset_ms: 150 }), noop));
    await act(async () => { await vi.advanceTimersByTimeAsync(FOLLOW_REFRESH_MS * 3 + 50); });
    expect(vi.mocked(api.getPresenterFollowStatus).mock.calls.length).toBeGreaterThanOrEqual(3);
    expect(on.result.current).toMatchObject({ enabled: true, offsetMs: 150 });
  });

  it("shows what the status says, not the page's own older settings, when it was turned on elsewhere", async () => {
    vi.mocked(api.getPresenterFollowStatus).mockResolvedValue(followStatus({ enabled: true, offset_ms: 120 }));
    const { result } = renderHook(() => usePresenterFollow(true, true, withFollow({ enabled: false, offset_ms: 0 }), noop));
    expect(result.current).toMatchObject({ enabled: false, offsetMs: 0 });
    await act(async () => undefined);
    expect(result.current).toMatchObject({ enabled: true, offsetMs: 120 });
  });

  it("shows a save at once, and an answer that was asked for before it never overwrites it", async () => {
    vi.mocked(api.getPresenterFollowStatus).mockResolvedValueOnce(followStatus({ enabled: true, offset_ms: 40 }));
    vi.mocked(api.getSettings).mockResolvedValue(withFollow({ enabled: true, offset_ms: 40 }));
    vi.useFakeTimers();
    const settings = withFollow({ enabled: false, offset_ms: 0 });
    const { result } = renderHook(() => usePresenterFollow(true, true, settings, noop));
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    expect(result.current.enabled).toBe(true);
    // The next look is asked before the save and answers after it; the look after the save does not answer at all.
    let old: (status: ReturnType<typeof followStatus>) => void = noop;
    vi.mocked(api.getPresenterFollowStatus)
      .mockImplementationOnce(() => new Promise((answer) => { old = answer; }))
      .mockImplementation(() => new Promise(() => undefined));
    await act(async () => { await vi.advanceTimersByTimeAsync(FOLLOW_REFRESH_MS); });
    await act(async () => { void result.current.setEnabled(false); await vi.advanceTimersByTimeAsync(10); });
    expect(result.current).toMatchObject({ enabled: false, offsetMs: 40 });
    await act(async () => { old(followStatus({ enabled: true, offset_ms: 40 })); await vi.advanceTimersByTimeAsync(10); });
    expect(result.current.enabled).toBe(false);
  });

  it("is off, with no offset, when the settings carry no presenter_follow", () => {
    const { result } = renderHook(() => usePresenterFollow(true, false, withFollow(), noop));
    expect(result.current).toMatchObject({ enabled: false, offsetMs: 0 });
  });

  it("saves the switch on top of the settings as they are now, keeps the offset and hands the answer on", async () => {
    vi.mocked(api.getSettings).mockResolvedValue(withFollow({ enabled: false, offset_ms: 250 }));
    const onSettings = vi.fn();
    const { result } = renderHook(() => usePresenterFollow(true, true, withFollow(), onSettings));
    let saved = false;
    await act(async () => { saved = await result.current.setEnabled(true); });
    expect(saved).toBe(true);
    const sent = vi.mocked(api.updateSettings).mock.calls[0]![0];
    expect(sent.propresenter.presenter_follow).toEqual({ enabled: true, offset_ms: 250, allow_template_change: false });
    // Nothing else of the settings is lost.
    expect(sent.propresenter.host).toBe("127.0.0.1");
    expect(sent.playback_api).toEqual(playbackSettings.settings.playback_api);
    expect(onSettings).toHaveBeenCalledTimes(1);
    expect(result.current.pending).toBeNull();
  });

  it("saves a whole-number offset in range, and refuses another without asking the backend", async () => {
    vi.mocked(api.getSettings).mockResolvedValue(withFollow({ enabled: true, offset_ms: 0 }));
    const { result } = renderHook(() => usePresenterFollow(true, true, withFollow({ enabled: true, offset_ms: 0 }), noop));
    await act(async () => { expect(await result.current.setOffset(-300)).toBe(true); });
    expect(vi.mocked(api.updateSettings).mock.calls[0]![0].propresenter.presenter_follow).toEqual({ enabled: true, offset_ms: -300, allow_template_change: false });
    vi.mocked(api.updateSettings).mockClear();
    for (const bad of [2001, -2001, 1.5, Number.NaN]) await act(async () => { expect(await result.current.setOffset(bad)).toBe(false); });
    expect(api.updateSettings).not.toHaveBeenCalled();
  });

  it("says in words that a save failed and leaves the switch where it was", async () => {
    vi.mocked(api.updateSettings).mockRejectedValue(new Error("boom"));
    vi.mocked(api.getPresenterFollowStatus).mockResolvedValue(followStatus({ enabled: false }));
    const onSettings = vi.fn();
    const { result } = renderHook(() => usePresenterFollow(true, true, withFollow(), onSettings));
    await act(async () => { expect(await result.current.setEnabled(true)).toBe(false); });
    expect(result.current.error).toBeTruthy();
    expect(result.current.enabled).toBe(false);
    expect(onSettings).not.toHaveBeenCalled();
  });

  it("Try again asks the route and keeps the new status", async () => {
    vi.mocked(api.presenterFollowTryAgain).mockResolvedValue(followStatus({ state: "ready", message: "Nothing to follow" }));
    const { result } = renderHook(() => usePresenterFollow(true, true, withFollow({ enabled: true, offset_ms: 0 }), noop));
    await act(async () => { result.current.tryAgain(); });
    expect(api.presenterFollowTryAgain).toHaveBeenCalledTimes(1);
    expect(result.current.status?.state).toBe("ready");
  });

  it("Reimport song asks for that song, keeps the new status, and says a refusal with the song", async () => {
    vi.mocked(api.reimportFollowSong).mockResolvedValueOnce(followStatus({ message: "asked" }));
    const { result } = renderHook(() => usePresenterFollow(true, true, withFollow({ enabled: true, offset_ms: 0 }), noop));
    await act(async () => { result.current.reimport("k2"); });
    expect(api.reimportFollowSong).toHaveBeenCalledWith("k2");
    expect(result.current.status?.message).toBe("asked");
    vi.mocked(api.reimportFollowSong).mockRejectedValueOnce(new Error("boom"));
    await act(async () => { result.current.reimport("k2"); });
    expect(result.current.reimportError?.song).toBe("k2");
    expect(result.current.pending).toBeNull();
  });
});
