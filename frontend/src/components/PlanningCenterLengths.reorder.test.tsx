import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "../api";
import { playbackStatus } from "../test/playbackFixtures";
import type { LengthPreview, OrderDone, OrderPreview, PlaybackStatusResponse, UpcomingServicePlans } from "../types";
import { PlanningCenterLengths } from "./PlanningCenterLengths";
import { orderReason } from "./planningCenterOrderWords";

// Update Services with the reorder inside its dialog: a switch (on) that is drawn only when the plan is not in Playback's order.
vi.mock("../api", () => ({ getLengthCategories: vi.fn(), chooseLengthCategory: vi.fn(), previewPlanLengths: vi.fn(), confirmPlanLengths: vi.fn(), restorePlanLengths: vi.fn(), getUpcomingServicePlans: vi.fn(), previewPlanOrder: vi.fn(), confirmPlanOrder: vi.fn(), restorePlanOrder: vi.fn(), previewPlanTitles: vi.fn(), confirmPlanTitles: vi.fn(), restorePlanTitles: vi.fn() }));

const ready = (extra: Partial<PlaybackStatusResponse> = {}) => playbackStatus({ planning_center_connected: true, captured_at: "2026-10-07T12:00:00Z", song_order: [1, 2], song_lengths: [268, null], discovery: "done", planning_center_update_service_type_id: "type", ...extra });
const lengths: LengthPreview = { token: "lengths-token", category: "Sunday Service", plan_title: "Sunday", plan_date: "2026-10-11", message: "", items: [{ item_id: "one", title: "Worship", old_length: 245, new_length: 268, status: "updated", reason: null }, { item_id: "two", title: "Second", old_length: 240, new_length: null, status: "skipped", reason: "No measured Playback length." }] };
const plans: UpcomingServicePlans = {
  upcoming_id: "sun-1", pinned_id: null, pinned_date: null,
  plans: [
    // The list holds the last 20 days too: last week's Sunday comes first and is not the plan the times preview names.
    { id: "sun-0", date: "2026-10-04", title: "Last Sunday", service_type_id: "type", service_type_name: "Sunday Service" },
    { id: "youth-1", date: "2026-10-11", title: "Sunday", service_type_id: "youth", service_type_name: "Youth" },
    { id: "sun-1", date: "2026-10-11", title: "Sunday", service_type_id: "type", service_type_name: "Sunday Service" },
  ],
};
const order: OrderPreview = {
  token: "order-token", plan: "Plan: Sunday, Sunday Service, 2026-10-11", moved: 2, message: "", expires_in_seconds: 300, note: "2 of the plan's items are in Playback's setlist; the other 1 keep their places.",
  items: [{ id: "i1", title: "Welcome", item_type: "item", from: 1, to: 1 }, { id: "i2", title: "Second Song", item_type: "song", from: 3, to: 2 }, { id: "i3", title: "First Song", item_type: "song", from: 2, to: 3 }],
};
const done = (extra: Partial<OrderDone> = {}): OrderDone => ({ outcome: "done", message: "Reordered 2 items in Planning Center and read the plan back in the new order.", moved: 2, order_now: ["i1", "i3", "i2"], ...extra });
const lengthsDone = () => ready({ planning_center_undo_available: true, planning_center_lengths: { status: "done", message: "Updated 1 songs in Planning Center: Worship 4:05 -> 4:28.", items: [], reload: "verified" } });
beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.previewPlanLengths).mockResolvedValue(lengths);
  vi.mocked(api.getUpcomingServicePlans).mockResolvedValue(plans);
  vi.mocked(api.previewPlanOrder).mockResolvedValue(order);
  vi.mocked(api.confirmPlanLengths).mockResolvedValue(lengthsDone());
  vi.mocked(api.confirmPlanOrder).mockResolvedValue(done());
  vi.mocked(api.getLengthCategories).mockResolvedValue([{ id: "type", name: "Sunday Service" }, { id: "youth", name: "Youth" }]);
});
const update = () => screen.getByRole("button", { name: "Update Services" });
const show = (extra: Partial<PlaybackStatusResponse> = {}, props: Partial<Parameters<typeof PlanningCenterLengths>[0]> = {}) => render(<PlanningCenterLengths status={ready(extra)} {...props} />);
const open = async () => { fireEvent.click(update()); return screen.findByRole("dialog"); };
const SWITCH = { name: "Also put the plan in Playback's order" };
const withSwitch = async () => { const dialog = await open(); return { dialog, toggle: await within(dialog).findByRole("switch", SWITCH) }; };
/** Let every answer the dialog is waiting for come in, then say nothing more was added. */
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)); });
const confirmButton = (dialog: HTMLElement) => within(dialog).getByRole("button", { name: "Update Services" });
/** After a write that did not reorder: Restore Services is there for the times, and a press never asks about the order. */
const orderNotRestorable = async () => { vi.mocked(api.restorePlanLengths).mockResolvedValue(ready({ planning_center_undo_available: false })); fireEvent.click(screen.getByRole("button", { name: "Restore Services" })); await waitFor(() => expect(api.restorePlanLengths).toHaveBeenCalledTimes(1)); expect(api.restorePlanOrder).not.toHaveBeenCalled(); };
const gone = () => waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

describe("when the switch is drawn", () => {
  it("a plan that is not in Playback's order: the switch is on, says how many items move and lists the ones that move", async () => {
    show(); const { dialog, toggle } = await withSwitch();
    expect(toggle).toBeChecked();
    expect(within(dialog).getByText(/2 of 3 items move\./)).toBeVisible();
    expect(within(dialog).getAllByRole("listitem").map(li => li.textContent)).toEqual(["Worship 4:05 → 4:28", "Second No change — No measured Playback length.", "Second Song Moves from 3 to 2", "First Song Moves from 2 to 3"]);
    expect(within(dialog).queryByText(/Welcome/)).not.toBeInTheDocument();
    // The button that opened it is the only one of its name, and there is no Reorder Services button.
    expect(screen.queryByRole("button", { name: /Reorder/ })).not.toBeInTheDocument();
    expect(confirmButton(dialog)).toBeEnabled();
  });
  it("names the plan by the times preview: its category, date and title (not last week's plan of the category)", async () => {
    show(); await withSwitch();
    expect(api.previewPlanOrder).toHaveBeenCalledTimes(1);
    expect(api.previewPlanOrder).toHaveBeenCalledWith({ plan_id: "sun-1", expected_date: "2026-10-11", expected_service_type: "Sunday Service", expected_title: "Sunday", match: "playback_order" });
  });
  it("the times are drawn first: a slow order answer neither delays nor blocks them", async () => {
    let answer: (p: OrderPreview) => void = () => undefined;
    vi.mocked(api.previewPlanOrder).mockReturnValue(new Promise(resolve => { answer = resolve; }));
    show(); const dialog = await open();
    expect(within(dialog).getByText(/4:05 → 4:28/)).toBeVisible(); expect(confirmButton(dialog)).toBeEnabled();
    expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument();
    answer(order); expect(await within(dialog).findByRole("switch", SWITCH)).toBeChecked();
  });
  it("asks nothing of the order until Update Services is pressed", () => {
    show(); expect(api.getUpcomingServicePlans).not.toHaveBeenCalled(); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it("the chosen category's plan; the loaded plan's category is the fallback", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue({ ...lengths, category: "Youth" });
    show({ planning_center_update_service_type_id: null }, { fallbackServiceTypeId: "youth" }); await withSwitch();
    expect(api.previewPlanOrder).toHaveBeenCalledWith(expect.objectContaining({ plan_id: "youth-1", expected_service_type: "Youth" }));
  });
  it("a title longer than the server takes is left out of the request; id, date and service type still name the plan", async () => {
    const long = "T".repeat(121);
    vi.mocked(api.previewPlanLengths).mockResolvedValue({ ...lengths, plan_title: long });
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: [{ ...plans.plans[2]!, title: long }] });
    show(); await withSwitch();
    expect(api.previewPlanOrder).toHaveBeenCalledWith({ plan_id: "sun-1", expected_date: "2026-10-11", expected_service_type: "Sunday Service", match: "playback_order" });
  });
});

describe("when there is no switch (and not a word about the order)", () => {
  const nothingAdded = async (dialog: HTMLElement) => {
    await settle();
    expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument(); expect(within(dialog).queryByText(/items move|Playback's order/)).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    // The times work exactly as before.
    expect(within(dialog).getByText(/4:05 → 4:28/)).toBeVisible(); expect(confirmButton(dialog)).toBeEnabled();
  };
  it("nothing moves: the plan is already in Playback's order", async () => {
    vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...order, moved: 0, items: order.items.map(r => ({ ...r, to: r.from })) });
    show(); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanOrder).toHaveBeenCalledTimes(1);
  });
  it("a Viewer window (no change allowed): the order is never asked", async () => {
    show({}, { canChange: false }); const dialog = await open(); await nothingAdded(dialog);
    expect(api.getUpcomingServicePlans).not.toHaveBeenCalled(); expect(api.previewPlanOrder).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Restore Services" })).not.toBeInTheDocument();
  });
  it("the list has no plan with the preview's category, date and title: the order is not asked", async () => {
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: [{ ...plans.plans[2]!, date: "2026-10-18" }] });
    show(); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanOrder).not.toHaveBeenCalled();
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: [{ ...plans.plans[2]!, title: "Another title" }] });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })); await gone();
    const again = await open(); await nothingAdded(again); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it("another category's plan of the same date and title is not the plan", async () => {
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: [plans.plans[1]!] });
    show(); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it("no category known: the order is not asked", async () => {
    show({ planning_center_update_service_type_id: null }); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it.each(["Playback has no setlist for 2026-10-11. Choose one first, or send item_ids_in_order.", "Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan.", "Stop the timer first; the plan is not changed while it is running."])("the order answer is refused (%s)", async message => {
    vi.mocked(api.previewPlanOrder).mockRejectedValue(new Error(message));
    show(); const dialog = await open(); await nothingAdded(dialog);
  });
  it("the list of services cannot be read", async () => {
    vi.mocked(api.getUpcomingServicePlans).mockRejectedValue(new Error("The list of services could not be loaded."));
    show(); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it("the length-only dialog has no switch, no order call, and confirm writes only the times", async () => {
    vi.mocked(api.previewPlanOrder).mockRejectedValue(new Error("no"));
    show(); const dialog = await open(); await settle();
    fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanLengths).toHaveBeenCalledWith("lengths-token"); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
    await orderNotRestorable();
  });
  it("the reasons Reorder was off still name the scan button the section shows", () => {
    expect(orderReason(ready({ song_order: [] }), "Scan Playback Library")).toBe("Press Scan Playback Library first to read Playback's order.");
    expect(orderReason(ready())).toBeNull(); expect(orderReason(ready({ playing: true }))).toBe("Stop Playback first.");
  });
  it("a window that stops being allowed to change things loses the switch at once", async () => {
    const view = show(); await withSwitch();
    view.rerender(<PlanningCenterLengths canChange={false} status={ready()} />);
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
    expect(within(screen.getByRole("dialog")).queryByText(/items move/)).not.toBeInTheDocument();
  });
  it("a status that stops the update closes the dialog and the switch with it", async () => {
    const view = show(); await withSwitch();
    view.rerender(<PlanningCenterLengths status={ready({ playing: true })} />);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
  });
});

describe("Update Services with the switch", () => {
  it("on: the order is written first, then the times, and both lines are said", async () => {
    show(); const { dialog } = await withSwitch(); fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(api.confirmPlanOrder).toHaveBeenCalledWith("order-token");
    expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1); expect(api.confirmPlanLengths).toHaveBeenCalledWith("lengths-token");
    expect(vi.mocked(api.confirmPlanOrder).mock.invocationCallOrder[0]!).toBeLessThan(vi.mocked(api.confirmPlanLengths).mock.invocationCallOrder[0]!);
    const lines = screen.getAllByRole("status").map(n => n.textContent);
    expect(lines[0]).toContain("Reordered 2 items in Planning Center"); expect(lines[1]).toContain("Updated 1 songs");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
  it("off: only the times, and no order call at all", async () => {
    show(); const { dialog, toggle } = await withSwitch(); fireEvent.click(toggle); expect(toggle).not.toBeChecked();
    fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanLengths).toHaveBeenCalledWith("lengths-token"); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
    await orderNotRestorable();
  });
  it("Cancel changes nothing, and the next time the switch is on again", async () => {
    show(); const { dialog, toggle } = await withSwitch(); fireEvent.click(toggle);
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })); await gone();
    expect(api.confirmPlanOrder).not.toHaveBeenCalled(); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
    await waitFor(() => expect(update()).toHaveFocus());
    const again = await open(); expect(await within(again).findByRole("switch", SWITCH)).toBeChecked();
  });
  it("the confirm button cannot be pressed twice while it writes", async () => {
    let finish: (d: OrderDone) => void = () => undefined;
    vi.mocked(api.confirmPlanOrder).mockReturnValue(new Promise(resolve => { finish = resolve; }));
    show(); const { dialog, toggle } = await withSwitch(); const go = confirmButton(dialog);
    fireEvent.click(go); fireEvent.click(go);
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(go).toBeDisabled(); expect(toggle).toBeDisabled(); expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeDisabled();
    finish(done()); await gone(); expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1);
  });
  it("the order was already right at confirm (unchanged): the times are still written, and there is nothing to restore", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done({ outcome: "unchanged", moved: 0, message: "The plan is already in that order; nothing was written." }));
    show(); const { dialog } = await withSwitch(); fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1); expect(screen.getAllByRole("status")[0]).toHaveTextContent("nothing was written");
    await orderNotRestorable();
  });
  it("only the order to write (no song time changes): the switch on keeps Update Services, which writes the order and nothing else", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue({ ...lengths, message: "Planning Center already matches Playback to the second.", items: [{ ...lengths.items[0]!, status: "skipped", reason: "Already the same." }] });
    show(); const { dialog, toggle } = await withSwitch();
    expect(within(dialog).getByText(/No song time changes, so only the order is written\./)).toBeVisible(); expect(within(dialog).getByText(/No change — Already the same\./)).toBeVisible();
    fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Restore Services" })).toBeEnabled();
    expect(toggle).not.toBeInTheDocument();
  });
  it("only the order to write, switch off: nothing to confirm", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue({ ...lengths, items: [{ ...lengths.items[0]!, status: "skipped", reason: "Already the same." }] });
    show(); const { dialog, toggle } = await withSwitch(); fireEvent.click(toggle);
    expect(within(dialog).queryByRole("button", { name: "Update Services" })).not.toBeInTheDocument(); expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeEnabled();
  });
});

describe("a reorder that does not go through stops before the times", () => {
  const press = async () => { show(); const { dialog } = await withSwitch(); fireEvent.click(confirmButton(dialog)); await gone(); };
  it.each([
    ["Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan.", "Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan. Nothing was changed."],
    ["Stop the timer first; the plan is not changed while it is running.", "Stop the timer first; the plan is not changed while it is running. Nothing was changed."],
    ["The plan's items changed since this was checked. Check the plan and ask again.", "The plan changed since this preview. Press Update Services to check it again. Nothing was changed."],
    ["Preview the order again before changing it.", "The plan changed since this preview. Press Update Services to check it again. Nothing was changed."],
  ])("the order is refused (%s): an alert, the times untouched, no Restore", async (message, line) => {
    vi.mocked(api.confirmPlanOrder).mockRejectedValue(new Error(message)); await press();
    expect(await screen.findByRole("alert")).toHaveTextContent(line);
    expect(api.confirmPlanLengths).not.toHaveBeenCalled(); expect(screen.queryByRole("button", { name: "Restore Services" })).not.toBeInTheDocument();
    // Both previews are single use: a new press asks again.
    fireEvent.click(update()); expect(api.previewPlanLengths).toHaveBeenCalledTimes(2);
  });
  it("the server skipped it: its message is an alert and the times are untouched", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done({ outcome: "skipped", moved: 0, message: "The plan's order was changed since the preview, so it was left as it is." })); await press();
    expect(await screen.findByRole("alert")).toHaveTextContent("so it was left as it is. The song times were not changed.");
    expect(api.confirmPlanLengths).not.toHaveBeenCalled(); expect(screen.queryByRole("button", { name: "Restore Services" })).not.toBeInTheDocument();
  });
  it("the answer could not be confirmed: an alert, the times untouched, and Restore Services is offered", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done({ outcome: "unconfirmed", message: "Planning Center's answer could not be confirmed. Check the plan." })); await press();
    expect(await screen.findByRole("alert")).toHaveTextContent("could not be confirmed. Check the plan. The song times were not changed.");
    expect(api.confirmPlanLengths).not.toHaveBeenCalled(); expect(screen.getByRole("button", { name: "Restore Services" })).toBeEnabled();
  });
  it("the order worked and the times then failed: both facts are said, and Restore Services is there", async () => {
    vi.mocked(api.confirmPlanLengths).mockRejectedValue(new Error("Planning Center did not allow this change.")); await press();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Planning Center did not allow this change. The order was changed, but the song times were not. Restore Services puts the order back.");
    expect(screen.getAllByRole("status")[0]).toHaveTextContent("Reordered 2 items"); expect(screen.getByRole("button", { name: "Restore Services" })).toBeEnabled();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("ONE Restore Services puts back everything the last Update Services changed", () => {
  const restore = () => screen.getByRole("button", { name: "Restore Services" });
  const press = async (steps: { toggle?: boolean } = {}) => { const view = show(); const { dialog, toggle } = await withSwitch(); if (steps.toggle === false) fireEvent.click(toggle); fireEvent.click(confirmButton(dialog)); await gone(); return view; };
  const timesBack = () => ready({ planning_center_undo_available: false, planning_center_lengths: { status: "done", message: "Restored 1 songs in Planning Center.", items: [], reload: "verified" } });
  it("is not there before anything was written, and there is no separate order or times button", () => {
    show(); expect(screen.queryByRole("button", { name: /Restore/ })).not.toBeInTheDocument();
  });
  it("after both writes there is ONE Restore Services; one press puts back the times and then the order, one line each, and it goes", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ message: "Put the plan's items back in the old order (2 moved).", moved: 2 })] });
    await press();
    expect(screen.getAllByRole("button", { name: /Restore/ })).toHaveLength(1); expect(screen.queryByRole("button", { name: /Restore Services (order|times)/ })).not.toBeInTheDocument();
    fireEvent.click(restore());
    await screen.findByText("Put the plan's items back in the old order (2 moved)."); expect(screen.getByText("Restored 1 songs in Planning Center.")).toBeVisible();
    expect(api.restorePlanLengths).toHaveBeenCalledTimes(1); expect(api.restorePlanOrder).toHaveBeenCalledTimes(1);
    expect(vi.mocked(api.restorePlanLengths).mock.invocationCallOrder[0]!).toBeLessThan(vi.mocked(api.restorePlanOrder).mock.invocationCallOrder[0]!);
    expect(screen.queryByRole("button", { name: /Restore/ })).not.toBeInTheDocument(); expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
  it("times only (the switch off): Restore Services puts back the times and never asks about the order", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    await press({ toggle: false }); fireEvent.click(restore());
    await screen.findByText("Restored 1 songs in Planning Center."); expect(api.restorePlanOrder).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: /Restore/ })).not.toBeInTheDocument();
  });
  it("order only (no song time changed): Restore Services puts back the order and never asks about the times", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue({ ...lengths, items: [{ ...lengths.items[0]!, status: "skipped", reason: "Already the same." }] });
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done());
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ message: "Put the plan's items back in the old order (2 moved).", moved: 2 })] });
    await press(); fireEvent.click(restore());
    await screen.findByText("Put the plan's items back in the old order (2 moved)."); expect(api.restorePlanLengths).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: /Restore/ })).not.toBeInTheDocument();
  });
  it("the times cannot be put back: it says so, the order is still put back, and Restore Services stays for the times", async () => {
    vi.mocked(api.restorePlanLengths).mockRejectedValue(new Error("Stop Playback before restoring Planning Center times."));
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ message: "Put the plan's items back in the old order (2 moved).", moved: 2 })] });
    await press(); fireEvent.click(restore());
    expect(await screen.findByRole("alert")).toHaveTextContent("The song times were not put back: Stop Playback before restoring Planning Center times.");
    expect(screen.getByText("Put the plan's items back in the old order (2 moved).")).toBeVisible(); expect(api.restorePlanOrder).toHaveBeenCalledTimes(1);
    expect(restore()).toBeEnabled();
    // The next press asks only for the part still to put back.
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack()); fireEvent.click(restore());
    await screen.findByText("Restored 1 songs in Planning Center."); expect(api.restorePlanOrder).toHaveBeenCalledTimes(1);
  });
  it("the order cannot be put back (a timer is running): it says so, the times are still put back, and Restore Services stays for the order", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    vi.mocked(api.restorePlanOrder).mockRejectedValueOnce(new Error("Stop the timer first; the plan is not changed while it is running."));
    await press(); fireEvent.click(restore());
    expect(await screen.findByRole("alert")).toHaveTextContent("The order was not put back: Stop the timer first; the plan is not changed while it is running.");
    expect(screen.getByText("Restored 1 songs in Planning Center.")).toBeVisible(); expect(restore()).toBeEnabled();
  });
  it("both fail: both are said, in one alert", async () => {
    vi.mocked(api.restorePlanLengths).mockRejectedValue(new Error("No."));
    vi.mocked(api.restorePlanOrder).mockRejectedValue(new Error("Nope."));
    await press(); fireEvent.click(restore());
    expect(await screen.findByRole("alert")).toHaveTextContent("The song times were not put back: No. The order was not put back: Nope.");
  });
  it("the plan's order was changed by a person since: the order part says so and is left alone; the times are still put back", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ outcome: "skipped", moved: 0, message: "The plan's order was changed since, so it was left as it is." })] });
    await press(); fireEvent.click(restore());
    expect(await screen.findByText("The plan's order was changed since, so it was left as it is.")).toBeVisible(); expect(screen.getByText("Restored 1 songs in Planning Center.")).toBeVisible();
    expect(screen.queryByRole("button", { name: /Restore/ })).not.toBeInTheDocument();
  });
  it("a window that stops being allowed to change things leaves the order alone: its Restore only puts the times back", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    const view = await press(); view.rerender(<PlanningCenterLengths canChange={false} status={ready({ planning_center_undo_available: true })} />);
    fireEvent.click(restore()); await screen.findByText("Restored 1 songs in Planning Center."); expect(api.restorePlanOrder).not.toHaveBeenCalled();
  });
  it("several kept reorders were put back: the line is the newest one's, the one this Update Services made", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ message: "Newest put back." }), done({ message: "An older one put back." })] });
    await press(); fireEvent.click(restore());
    await screen.findByText("Newest put back."); expect(screen.queryByText("An older one put back.")).not.toBeInTheDocument();
  });
  it("is off while Playback plays", async () => {
    const view = await press(); view.rerender(<PlanningCenterLengths status={ready({ playing: true })} />);
    expect(restore()).toBeDisabled();
  });
  it("a Viewer window is never shown the order part: the times Restore still works and asks nothing about the order", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    show({ planning_center_undo_available: true }, { canChange: false }); fireEvent.click(restore());
    await screen.findByText("Restored 1 songs in Planning Center."); expect(api.restorePlanOrder).not.toHaveBeenCalled();
  });
});
