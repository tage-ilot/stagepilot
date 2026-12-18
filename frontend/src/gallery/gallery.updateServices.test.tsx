import { render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { Frame } from "./Gallery";
import { installMadeUpApi } from "./madeUpApi";

/** The Update Services group: the dialog with and without the reorder switch, and the results, with the made-up (backend-less) answers. */
const real = window.fetch;
beforeEach(() => { installMadeUpApi(); window.localStorage.clear(); });
afterEach(() => { window.fetch = real; });
const WAIT = { timeout: 15000 };
const sample = (id: string) => document.querySelector(`[data-sample="update-services-${id}"]`) as HTMLElement;
const SWITCH = { name: "Also put the plan in Playback's order" };
const NAMES = { name: "Also change the song names in Services to match Playback" };

describe("Update Services in the gallery", () => {
  it("lists every state", () => {
    render(<Frame only={["update-services"]} />);
    const ids = Array.from(document.querySelectorAll('[data-group="update-services"] [data-sample]')).map((node) => node.getAttribute("data-sample")?.replace("update-services-", ""));
    expect(ids).toEqual(["ready", "toggle-on", "toggle-off", "no-toggle-nothing", "no-toggle-failed", "no-toggle-viewer", "done", "restored", "names-off", "names-on", "names-only", "no-names-nothing", "no-names-failed", "names-done", "names-kept", "names-restored", "lengths-done", "reorder-failed"]);
  });

  it("ready has ONE Services button and no Reorder Services button anywhere", () => {
    render(<Frame only={["update-services"]} />);
    expect(within(sample("ready")).getByRole("button", { name: "Update Services" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /Reorder/ })).toBeNull(); expect(within(sample("ready")).queryByRole("dialog")).toBeNull();
  });

  it("the switch is on and lists the items that move; off leaves the items listed and the switch off", async () => {
    render(<Frame only={["update-services"]} />);
    const on = await within(sample("toggle-on")).findByRole("dialog", { name: "Update Services?" }, WAIT);
    expect(await within(on).findByRole("switch", SWITCH, WAIT)).toBeChecked();
    expect(on).toHaveTextContent("2 of 4 items move."); expect(on).toHaveTextContent("Holy Forever Moves from 3 to 2"); expect(on).toHaveTextContent("5:12 → 5:38");
    expect(on).not.toHaveTextContent("Welcome");
    const off = within(sample("toggle-off"));
    await waitFor(() => expect(off.getByRole("switch", SWITCH)).not.toBeChecked(), WAIT);
  });

  it.each(["no-toggle-nothing", "no-toggle-failed", "no-toggle-viewer"])("%s: the dialog has the song times and no word about the order", async (id) => {
    render(<Frame only={["update-services"]} />);
    const dialog = await within(sample(id)).findByRole("dialog", { name: "Update Services?" }, WAIT);
    await within(dialog).findByText(/5:12 → 5:38/, undefined, WAIT);
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(within(dialog).queryByRole("switch")).toBeNull(); expect(dialog).not.toHaveTextContent(/items move|Playback's order/); expect(within(sample(id)).queryByRole("alert")).toBeNull();
  });

  it("both written (order first), the one Restore Services puts both back; a refused reorder leaves the times alone", async () => {
    render(<Frame only={["update-services"]} />);
    await waitFor(() => expect(within(sample("done")).getByRole("button", { name: "Restore Services" })).toBeInTheDocument(), WAIT);
    const done = sample("done"); expect(within(done).queryByRole("dialog")).toBeNull(); expect(within(done).getAllByRole("button", { name: /Restore/ })).toHaveLength(1);
    const lines = within(done).getAllByRole("status").map((node) => node.textContent); expect(lines[0]).toContain("Reordered 2 items"); expect(lines[1]).toContain("Updated 2 songs");
    await waitFor(() => expect(sample("restored")).toHaveTextContent("Put the old order back in Planning Center (2 items)."), WAIT);
    expect(sample("restored")).toHaveTextContent("Restored 2 songs in Planning Center."); expect(within(sample("restored")).queryByRole("button", { name: /Restore/ })).toBeNull();
    const failed = sample("reorder-failed");
    await waitFor(() => expect(within(failed).getByRole("alert")).toHaveTextContent("Planning Center did not allow this change."), WAIT);
    expect(failed).toHaveTextContent("Nothing was changed."); expect(failed).not.toHaveTextContent("Updated 2 songs"); expect(within(failed).queryByRole("button", { name: /Restore Services/ })).toBeNull(); expect(within(failed).queryByRole("dialog")).toBeNull();
  }, 60000);

  it("the names switch is off by default, lists every name old → new, and sits under the reorder switch", async () => {
    render(<Frame only={["update-services"]} />);
    const off = await within(sample("names-off")).findByRole("dialog", { name: "Update Services?" }, WAIT);
    const names = await within(off).findByRole("switch", NAMES, WAIT);
    expect(names).not.toBeChecked(); expect(off).toHaveTextContent("2 song names differ from Playback."); expect(off).toHaveTextContent("Holy Forever → Holy Forever (Radio Edit)"); expect(off).toHaveTextContent("Goodness of God → Goodness of God (Acoustic)");
    const switches = within(off).getAllByRole("switch").map((node) => node.getAttribute("aria-label") ?? node.closest("label")?.textContent); expect(switches[0]).toContain("Playback's order"); expect(switches[1]).toContain("song names");
    await waitFor(() => expect(within(sample("names-on")).getByRole("switch", NAMES)).toBeChecked(), WAIT);
  });

  it("only the names differ: the names switch and no reorder switch; every name matching or a failed check: no names switch and no error", async () => {
    render(<Frame only={["update-services"]} />);
    const only = await within(sample("names-only")).findByRole("dialog", { name: "Update Services?" }, WAIT);
    expect(await within(only).findByRole("switch", NAMES, WAIT)).not.toBeChecked(); expect(within(only).queryByRole("switch", SWITCH)).toBeNull(); expect(only).not.toHaveTextContent(/items move/);
    const nothing = await within(sample("no-names-nothing")).findByRole("dialog", { name: "Update Services?" }, WAIT);
    const failed = await within(sample("no-names-failed")).findByRole("dialog", { name: "Update Services?" }, WAIT);
    await within(failed).findByRole("switch", SWITCH, WAIT); await new Promise((resolve) => setTimeout(resolve, 400));
    expect(within(nothing).queryByRole("switch")).toBeNull(); expect(within(failed).queryByRole("switch", NAMES)).toBeNull(); expect(within(sample("no-names-failed")).queryByRole("alert")).toBeNull();
  });

  it("order, names and times each get their line; Planning Center keeping a name is said in words; one Restore Services puts all back", async () => {
    render(<Frame only={["update-services"]} />);
    await waitFor(() => expect(within(sample("names-done")).getByRole("button", { name: "Restore Services" })).toBeInTheDocument(), WAIT);
    const done = sample("names-done"); expect(within(done).queryByRole("dialog")).toBeNull(); expect(within(done).getAllByRole("button", { name: /Restore/ })).toHaveLength(1);
    const lines = within(done).getAllByRole("status").map((node) => node.textContent); expect(lines[0]).toContain("Reordered 2 items"); expect(lines[1]).toContain("Changed 2 song name(s)"); expect(lines[2]).toContain("Updated 2 songs");
    const kept = sample("names-kept");
    await waitFor(() => expect(within(kept).getByRole("alert")).toHaveTextContent("Planning Center kept the song's own name; change it in Planning Center's song."), WAIT);
    expect(kept).toHaveTextContent("The song times were updated."); expect(kept).not.toHaveTextContent("Changed 2 song name(s)");
    await waitFor(() => expect(sample("names-restored")).toHaveTextContent("Put 2 song name(s) back."), WAIT);
    expect(sample("names-restored")).toHaveTextContent("Put the old order back in Planning Center (2 items)."); expect(sample("names-restored")).toHaveTextContent("Restored 2 songs in Planning Center."); expect(within(sample("names-restored")).queryByRole("button", { name: /Restore/ })).toBeNull();
  }, 60000);

  it("lengths already applied: Update Services is enabled, the dialog says so and still offers both switches", async () => {
    render(<Frame only={["update-services"]} />);
    const dialog = await within(sample("lengths-done")).findByRole("dialog", { name: "Update Services?" }, WAIT);
    for (const button of within(sample("lengths-done")).getAllByRole("button", { name: "Update Services" })) expect(button).toBeEnabled();
    expect(await within(dialog).findByRole("switch", NAMES, WAIT)).not.toBeChecked(); expect(await within(dialog).findByRole("switch", SWITCH, WAIT)).toBeChecked();
    expect(dialog).toHaveTextContent("Planning Center already has these lengths."); expect(dialog).not.toHaveTextContent("5:12 → 5:38");
  });
});
