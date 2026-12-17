import { render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { Frame } from "./Gallery";
import { installMadeUpApi } from "./madeUpApi";

/** The Reorder Services group: every state of the button, its preview and its result, with the made-up (backend-less) answers. */
const real = window.fetch;
beforeEach(() => { installMadeUpApi(); window.localStorage.clear(); });
afterEach(() => { window.fetch = real; });
const WAIT = { timeout: 15000 };
const sample = (id: string) => document.querySelector(`[data-sample="song-order-reorder-${id}"]`) as HTMLElement;
const reorder = (id: string) => within(sample(id)).getByRole("button", { name: "Reorder Services" });

describe("Reorder Services in the gallery", () => {
  it("lists every state", () => {
    render(<Frame only={["song-order-reorder"]} />);
    const ids = Array.from(document.querySelectorAll('[data-group="song-order-reorder"] [data-sample]')).map((node) => node.getAttribute("data-sample")?.replace("song-order-reorder-", ""));
    expect(ids).toEqual(["ready", "off-no-order", "off-playing", "off-changed", "viewer", "preview", "done", "restored"]);
  });

  it.each([
    ["off-no-order", "Press Scan Playback Library first to read Playback's order."],
    ["off-playing", "Stop Playback first."],
    ["off-changed", "Your Services plan changed since the last scan. Scan the setlist again before updating Planning Center."],
  ] as const)("%s is greyed out and says why to the eye and to a screen reader", (id, reason) => {
    render(<Frame only={["song-order-reorder"]} />);
    expect(reorder(id)).toBeDisabled(); expect(reorder(id).closest("span[title]")).toHaveAttribute("title", reason); expect(reorder(id)).toHaveAccessibleDescription(reason);
  });

  it("ready is on, beside Update Services; a Viewer has no Reorder action", () => {
    render(<Frame only={["song-order-reorder"]} />);
    expect(reorder("ready")).toBeEnabled(); expect(within(sample("ready")).getByRole("button", { name: "Update Services" })).toBeInTheDocument();
    expect(within(sample("viewer")).queryByRole("button", { name: "Reorder Services" })).toBeNull();
    expect(within(sample("viewer")).getByRole("button", { name: "Update Services" })).toBeInTheDocument();
  });

  it("the preview, the result with Restore, and the restored line, reached by pressing the buttons", async () => {
    render(<Frame only={["song-order-reorder"]} />);
    expect(within(sample("ready")).queryByRole("dialog")).toBeNull();
    const dialog = await within(sample("preview")).findByRole("dialog", { name: "Reorder Services?" }, WAIT);
    expect(dialog).toHaveTextContent("Plan: Sunday Morning, Weekend Services, 2026-11-22"); expect(dialog).toHaveTextContent("Holy Forever Moves from 3 to 2"); expect(dialog).toHaveTextContent("Welcome Stays at 1");
    await waitFor(() => expect(within(sample("done")).getByRole("button", { name: "Restore Services order" })).toBeInTheDocument(), WAIT);
    expect(sample("done")).toHaveTextContent("Moved 2 items in Planning Center."); expect(within(sample("done")).queryByRole("dialog")).toBeNull();
    await waitFor(() => expect(sample("restored")).toHaveTextContent("Put the old order back in Planning Center (2 items)."), WAIT);
    expect(within(sample("restored")).queryByRole("button", { name: "Restore Services order" })).toBeNull();
    expect(screen.queryAllByRole("alert").length).toBe(0);
  }, 60000);
});
