import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import * as api from "../api";
import type { PlaybackController } from "../hooks/usePlaybackInput";
import { libraryController } from "../test/libraryFixtures";
import { playbackStatus } from "../test/playbackFixtures";
import type { PlaybackStatusResponse } from "../types";
import { PlaybackApiPanel } from "./PlaybackApiPanel";

vi.mock("../api", async importOriginal => ({ ...(await importOriginal<typeof import("../api")>()), previewPlanLengths: vi.fn(), getUpcomingServicePlans: vi.fn(), previewPlanOrder: vi.fn(), previewPlanTitles: vi.fn() }));

// The Song order section: ONE Services button, Update Services. The reorder is a switch inside its dialog; there is no Reorder Services button.
const controller = (extra: Partial<PlaybackStatusResponse> = {}): PlaybackController => ({
  status: playbackStatus({ order_source: "library", order_library_note: null, planning_center_connected: true, captured_at: "2026-10-07T12:00:00Z", song_order: [1, 2], song_lengths: [268, null], discovery: "done", planning_center_update_service_type_id: "type", ...extra }),
  events: [], error: null, message: null, pending: null, saveArrangement: vi.fn(async () => true), save: vi.fn().mockResolvedValue(true), selectSource: vi.fn().mockResolvedValue(true),
  scan: vi.fn(), cancelScan: vi.fn(), discover: vi.fn(), refreshFromLibrary: vi.fn(), libraryRead: null,
});
beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.previewPlanLengths).mockResolvedValue({ token: "l", category: "Sunday Service", plan_title: "Sunday", plan_date: "2026-10-11", message: "", items: [{ item_id: "one", title: "Worship", old_length: 245, new_length: 268, status: "updated", reason: null }] });
  vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ upcoming_id: "sun-1", pinned_id: null, pinned_date: null, plans: [{ id: "sun-1", date: "2026-10-11", title: "Sunday", service_type_id: "type", service_type_name: "Sunday Service" }] });
  vi.mocked(api.previewPlanOrder).mockResolvedValue({ token: "o", plan: "Plan: Sunday, Sunday Service, 2026-10-11", moved: 1, message: "", note: "", expires_in_seconds: 300, items: [{ id: "a", title: "Holy Forever", item_type: "song", from: 3, to: 2 }, { id: "b", title: "Goodness of God", item_type: "song", from: 2, to: 3 }] });
});
const SWITCH = { name: "Also put the plan in Playback's order" };

describe("one Update Services in the Song order section", () => {
  it("has no Reorder Services button and no category arrow for the order, in any state", () => {
    for (const extra of [{}, { song_order: [], captured_at: null, order_source: "none" as const }, { playing: true }]) {
      const view = render(<PlaybackApiPanel library={libraryController("ready")} playback={controller(extra)} />);
      expect(screen.queryByRole("button", { name: /Reorder/ })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Choose service plan category for the order" })).not.toBeInTheDocument();
      expect(screen.getAllByRole("button", { name: "Choose service plan category" })).toHaveLength(1); expect(screen.getAllByRole("button", { name: "Update Services" })).toHaveLength(1);
      view.unmount();
    }
  });
  it("Update Services is in the section's own band", () => {
    render(<PlaybackApiPanel playback={controller()} />);
    expect(screen.getByRole("button", { name: "Update Services" }).closest("section")).toHaveAttribute("data-section", "band");
  });
  it("the dialog offers the reorder when the plan is not in Playback's order", async () => {
    render(<PlaybackApiPanel library={libraryController("ready")} playback={controller()} />);
    fireEvent.click(screen.getByRole("button", { name: "Update Services" }));
    const dialog = await screen.findByRole("dialog"); expect(await within(dialog).findByRole("switch", SWITCH)).toBeChecked();
    expect(within(dialog).getByText(/1 of 2 items move\./)).toBeVisible();
  });
  it("the loaded plan's category is the fallback when none was chosen", async () => {
    render(<PlaybackApiPanel library={libraryController("ready")} plan={{ id: "sun-1", title: "Sunday", date: "2026-10-11", service_type: "Sunday Service", service_type_id: "type", songs: [] } as never} playback={controller({ planning_center_update_service_type_id: null })} />);
    fireEvent.click(screen.getByRole("button", { name: "Update Services" }));
    expect(await within(await screen.findByRole("dialog")).findByRole("switch", SWITCH)).toBeChecked();
  });
  it("a Viewer window (no change allowed): the dialog has no switch and the order is never asked", async () => {
    render(<PlaybackApiPanel library={libraryController("ready", { canPair: false })} playback={controller()} />);
    fireEvent.click(screen.getByRole("button", { name: "Update Services" }));
    const dialog = await screen.findByRole("dialog"); await waitFor(() => expect(within(dialog).getByText(/4:05 → 4:28/)).toBeVisible());
    await new Promise(resolve => setTimeout(resolve, 25));
    expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument(); expect(api.getUpcomingServicePlans).not.toHaveBeenCalled(); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
});
