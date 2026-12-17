import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { PlaybackController } from "../hooks/usePlaybackInput";
import { libraryController } from "../test/libraryFixtures";
import { playbackStatus } from "../test/playbackFixtures";
import type { PlaybackStatusResponse } from "../types";
import { PlaybackApiPanel } from "./PlaybackApiPanel";

// The Song order section: Reorder Services stands beside Update Services and is a Viewer's no-show.
const controller = (extra: Partial<PlaybackStatusResponse> = {}): PlaybackController => ({
  status: playbackStatus({ order_source: "library", order_library_note: null, planning_center_connected: true, captured_at: "2026-10-07T12:00:00Z", planning_center_update_service_type_id: "type", ...extra }),
  events: [], error: null, message: null, pending: null, saveArrangement: vi.fn(async () => true), save: vi.fn().mockResolvedValue(true), selectSource: vi.fn().mockResolvedValue(true),
  scan: vi.fn(), cancelScan: vi.fn(), discover: vi.fn(), refreshFromLibrary: vi.fn(), libraryRead: null,
});

describe("Reorder Services in the Song order section", () => {
  it("is drawn beside Update Services, in the section's own band", () => {
    render(<PlaybackApiPanel playback={controller()} />);
    const update = screen.getByRole("button", { name: "Update Services" }); const reorder = screen.getByRole("button", { name: "Reorder Services" });
    expect(reorder.closest("section")).toBe(update.closest("section")); expect(reorder.closest("section")).toHaveAttribute("data-section", "band");
    expect(reorder).toBeEnabled();
  });
  it("greyed with no order read yet; the reason names the scan button the section shows", () => {
    render(<PlaybackApiPanel library={libraryController("ready")} playback={controller({ song_order: [], captured_at: null, order_source: "none" })} />);
    expect(screen.getByRole("button", { name: "Reorder Services" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Reorder Services" })).toHaveAccessibleDescription("Press Scan Playback Library first to read Playback's order.");
  });
  it("a Viewer window (no change allowed) shows no Reorder action and no category arrow", () => {
    render(<PlaybackApiPanel library={libraryController("ready", { canPair: false })} playback={controller()} />);
    expect(screen.queryByRole("button", { name: "Reorder Services" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Choose service plan category for the order" })).not.toBeInTheDocument();
  });
});
