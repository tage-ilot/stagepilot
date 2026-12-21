import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import * as api from "../api";
import { libraryController, libraryOf, lightkeyOf } from "../gallery/fixtures";
import { helperStatus, linkController } from "../test/propresenterLinkFixtures";
import type { HelperRestartResult, HelperUpdateResult } from "../types";
import { HelperLinkActions } from "./HelperLinkActions";
import { HelperBusyContext, busyWords, helperBusyReason } from "./helperBusy";
import { lightkeyBoxProps, playbackBoxProps, proPresenterBoxProps } from "./helperBoxProps";
import { HelperSetupBox } from "./sections";

vi.mock("../api", async (original) => ({
  ...(await original<typeof import("../api")>()),
  restartHelperLink: vi.fn(),
  updateHelperLink: vi.fn(),
}));

const restarted = (over: Partial<HelperRestartResult> = {}): HelperRestartResult => ({
  link: "library_link", restarted: true, back: true, back_after_s: 3, version: "0.6.2", message: "The Library Link restarted and answers again after about 3 seconds (version 0.6.2).",
  tell_the_user: "The Library Link restarted and answers again after about 3 seconds (version 0.6.2).", ...over,
});
const updated = (over: Partial<HelperUpdateResult> = {}): HelperUpdateResult => ({
  link: "library_link", result: "updated", from: "0.6.1", to: "0.6.2", message: "x", tell_the_user: "The Library Link was updated from 0.6.1 to 0.6.2.", ...over,
});

afterEach(() => { vi.clearAllMocks(); });

describe("HelperLinkActions: Restart and Try the update again", () => {
  it("draws nothing when neither applies, and only the button that applies", () => {
    const { container, rerender } = render(<HelperLinkActions canRestart={false} canRetryUpdate={false} link="library_link" name="Library Link" />);
    expect(container).toBeEmptyDOMElement();
    rerender(<HelperLinkActions canRestart canRetryUpdate={false} link="library_link" name="Library Link" />);
    expect(screen.getByRole("button", { name: "Restart the Library Link" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /update again/ })).not.toBeInTheDocument();
    rerender(<HelperLinkActions canRestart={false} canRetryUpdate link="library_link" name="Library Link" />);
    expect(screen.getByRole("button", { name: "Try the Library Link update again" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /Restart/ })).not.toBeInTheDocument();
  });

  it("restarts the named link, says it is running, and then says what happened in the helper's words", async () => {
    let finish: (value: HelperRestartResult) => void = () => undefined;
    vi.mocked(api.restartHelperLink).mockReturnValue(new Promise((resolve) => { finish = resolve; }));
    render(<HelperLinkActions canRestart canRetryUpdate link="lightkey_helper" name="Lightkey helper" />);
    await userEvent.setup().click(screen.getByRole("button", { name: "Restart the Lightkey helper" }));
    expect(api.restartHelperLink).toHaveBeenCalledWith("lightkey_helper");
    // Running: the button says so and both are held.
    const running = screen.getByRole("button", { name: "Restart the Lightkey helper" });
    await waitFor(() => expect(running).toHaveTextContent("Restarting"));
    expect(running).toBeDisabled();
    expect(screen.getByRole("button", { name: /update again/ })).toBeDisabled();
    finish(restarted({ tell_the_user: "The Lightkey helper restarted and answers again after about 2 seconds." }));
    expect(await screen.findByRole("status")).toHaveTextContent("The Lightkey helper restarted and answers again after about 2 seconds.");
    expect(screen.getByRole("button", { name: "Restart the Lightkey helper" })).toBeEnabled();
  });

  it("says plainly when it did not come back and when a request failed", async () => {
    const user = userEvent.setup();
    vi.mocked(api.restartHelperLink).mockResolvedValueOnce(restarted({ restarted: false, back: false, tell_the_user: "StagePilot asked the Library Link to restart, but it did not answer again within 60 seconds. Check the Playback computer." }));
    render(<HelperLinkActions canRestart canRetryUpdate={false} link="library_link" name="Library Link" />);
    await user.click(screen.getByRole("button", { name: /Restart/ }));
    expect(await screen.findByTestId("library_link-actions-result")).toHaveTextContent("did not answer again within 60 seconds");
    expect(screen.getByTestId("library_link-actions-result")).toHaveClass("text-warning-text");
    vi.mocked(api.restartHelperLink).mockRejectedValueOnce(new Error("Not now: a song is playing. Wait until it has finished, then ask again."));
    await user.click(screen.getByRole("button", { name: /Restart/ }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("a song is playing"));
  });

  it("tries the update again and reports updated, not updated with the reason, and already current", async () => {
    const user = userEvent.setup();
    render(<HelperLinkActions canRestart={false} canRetryUpdate link="propresenter_link" name="ProPresenter Link" />);
    const press = () => user.click(screen.getByRole("button", { name: "Try the ProPresenter Link update again" }));
    vi.mocked(api.updateHelperLink).mockResolvedValueOnce(updated({ link: "propresenter_link" }));
    await press();
    expect(api.updateHelperLink).toHaveBeenCalledWith("propresenter_link");
    expect(await screen.findByRole("status")).toHaveTextContent("was updated from 0.6.1 to 0.6.2");
    expect(screen.getByTestId("propresenter_link-actions-result")).toHaveClass("text-success-text");
    vi.mocked(api.updateHelperLink).mockResolvedValueOnce(updated({ result: "not_updated", tell_the_user: "Not now: a song is playing. Wait until it has finished, then ask again." }));
    await press();
    await waitFor(() => expect(screen.getByTestId("propresenter_link-actions-result")).toHaveTextContent("Not now: a song is playing."));
    expect(screen.getByTestId("propresenter_link-actions-result")).toHaveClass("text-warning-text");
    vi.mocked(api.updateHelperLink).mockResolvedValueOnce(updated({ result: "already_current", tell_the_user: "The ProPresenter Link already runs the version StagePilot carries (0.1.8)." }));
    await press();
    await waitFor(() => expect(screen.getByTestId("propresenter_link-actions-result")).toHaveTextContent("already runs"));
  });

  it("is disabled with the sentence an AI would get while something is playing, and asks nothing", async () => {
    const reason = helperBusyReason(true, false);
    expect(reason).toBe(busyWords("a song is playing"));
    expect(reason).toBe("Not now: a song is playing. Wait until it has finished, then ask again.");
    expect(helperBusyReason(false, true)).toBe("Not now: the song timer is running. Wait until it has finished, then ask again.");
    expect(helperBusyReason(false, false)).toBeNull();
    render(<HelperBusyContext.Provider value={reason}><HelperLinkActions canRestart canRetryUpdate link="library_link" name="Library Link" /></HelperBusyContext.Provider>);
    const restart = screen.getByRole("button", { name: "Restart the Library Link" });
    const again = screen.getByRole("button", { name: "Try the Library Link update again" });
    expect(restart).toBeDisabled();
    expect(again).toBeDisabled();
    expect(restart).toHaveAttribute("title", reason!);
    expect(screen.getByTestId("library_link-actions-busy")).toHaveTextContent(reason!);
    await userEvent.setup().click(restart);
    expect(api.restartHelperLink).not.toHaveBeenCalled();
    expect(api.updateHelperLink).not.toHaveBeenCalled();
  });
});

describe("HelperSetupBox: where the two buttons are drawn", () => {
  const buttons = (ui: React.ReactElement) => {
    const { unmount } = render(ui);
    const found = { restart: Boolean(screen.queryByRole("button", { name: /^Restart the / })), again: Boolean(screen.queryByRole("button", { name: /update again$/ })) };
    unmount();
    return found;
  };
  const withLibrary = (state: "ready" | "outdated", over: Parameters<typeof libraryOf>[1]) => libraryController(libraryOf(state, over));

  it("the Library Link: Restart when it answers and can restart; Try again only when the update is manual and it can update itself", () => {
    expect(buttons(<HelperSetupBox {...playbackBoxProps(withLibrary("ready", {}), true)} />)).toEqual({ restart: false, again: false });
    expect(buttons(<HelperSetupBox {...playbackBoxProps(withLibrary("ready", { restart: true }), true)} />)).toEqual({ restart: true, again: false });
    const gaveUp = { restart: true, updater: true, update: { mode: "manual" as const, version: "0.4.0", message: "The Library Link could not update itself. Run the setup command on the Playback computer to update it." } };
    expect(buttons(<HelperSetupBox {...playbackBoxProps(withLibrary("outdated", gaveUp), true)} />)).toEqual({ restart: true, again: true });
    // Automatic: StagePilot is doing it. Cannot update itself: the setup command is the way. Not answering: nothing to press.
    expect(buttons(<HelperSetupBox {...playbackBoxProps(withLibrary("outdated", { restart: true, update: { mode: "automatic", version: "0.4.0" } }), true)} />)).toEqual({ restart: true, again: false });
    expect(buttons(<HelperSetupBox {...playbackBoxProps(withLibrary("outdated", { ...gaveUp, updater: false }), true)} />)).toEqual({ restart: true, again: false });
    expect(buttons(<HelperSetupBox {...playbackBoxProps(libraryController(libraryOf("unreachable", { restart: true })), true)} />)).toEqual({ restart: false, again: false });
  });

  it("the Lightkey helper and the ProPresenter Link follow the same two rules", () => {
    const lightkey = (helper: object) => lightkeyBoxProps(lightkeyOf({ helper: { version: "0.6.1", outdated: false, ...helper } }));
    expect(buttons(<HelperSetupBox {...lightkey({ updater: true })} />)).toEqual({ restart: false, again: false });
    expect(buttons(<HelperSetupBox {...lightkey({ updater: true, restart: true })} />)).toEqual({ restart: true, again: false });
    expect(buttons(<HelperSetupBox {...lightkey({ updater: true, restart: true, update: { mode: "manual", version: "0.6.2", message: "gave up" } })} />)).toEqual({ restart: true, again: true });
    expect(buttons(<HelperSetupBox {...lightkeyBoxProps(lightkeyOf({ link: "unreachable", helper: undefined }))} />)).toEqual({ restart: false, again: false });
    const status = helperStatus("outdated");
    const link = (over: object) => proPresenterBoxProps({ ...linkController(status), status: { ...status, ...over } }, true);
    expect(buttons(<HelperSetupBox {...link({ restart: true })} />)).toEqual({ restart: true, again: false });
    expect(buttons(<HelperSetupBox {...link({ restart: true, updater: true, update: { mode: "manual", version: "0.1.8", message: "gave up" } })} />)).toEqual({ restart: true, again: true });
  });

  it("is drawn inside the box next to the helper's own line, whether the box is quiet or open", () => {
    const { unmount } = render(<HelperSetupBox {...playbackBoxProps(withLibrary("ready", { restart: true, resources: { open_files: 40, file_limit: 4096, summary: "Open files 40 of 4096" } }), true)} />);
    const actions = screen.getByTestId("library_link-actions");
    expect(within(actions).getByRole("button", { name: "Restart the Library Link" })).toBeInTheDocument();
    expect(screen.getByTestId("helper-resources-line")).toHaveTextContent("Open files 40 of 4096");
    unmount();
    render(<HelperSetupBox {...playbackBoxProps(withLibrary("outdated", { restart: true, updater: true, update: { mode: "manual", version: "0.4.0" } }), true)} />);
    expect(screen.getByTestId("playback-install")).toContainElement(screen.getByTestId("library_link-actions"));
  });
});
