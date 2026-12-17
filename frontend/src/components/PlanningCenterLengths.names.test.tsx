import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "../api";
import { playbackStatus } from "../test/playbackFixtures";
import type { LengthPreview, OrderDone, OrderPreview, PlaybackStatusResponse, TitleDone, TitlePreview, UpcomingServicePlans } from "../types";
import { PlanningCenterLengths } from "./PlanningCenterLengths";

// Update Services with the second switch: the song names in Services changed to Playback's. Off by default, drawn only when a name differs.
vi.mock("../api", () => ({ getLengthCategories: vi.fn(), chooseLengthCategory: vi.fn(), previewPlanLengths: vi.fn(), confirmPlanLengths: vi.fn(), restorePlanLengths: vi.fn(), getUpcomingServicePlans: vi.fn(), previewPlanOrder: vi.fn(), confirmPlanOrder: vi.fn(), restorePlanOrder: vi.fn(), previewPlanTitles: vi.fn(), confirmPlanTitles: vi.fn(), restorePlanTitles: vi.fn() }));

const ready = (extra: Partial<PlaybackStatusResponse> = {}) => playbackStatus({ planning_center_connected: true, captured_at: "2026-10-07T12:00:00Z", song_order: [1, 2], song_lengths: [268, null], discovery: "done", planning_center_update_service_type_id: "type", ...extra });
const lengths: LengthPreview = { token: "lengths-token", category: "Sunday Service", plan_title: "Sunday", plan_date: "2026-10-11", message: "", items: [{ item_id: "one", title: "Worship", old_length: 245, new_length: 268, status: "updated", reason: null }] };
const noTimes: LengthPreview = { ...lengths, message: "Planning Center already matches Playback to the second.", items: [{ ...lengths.items[0]!, status: "skipped", reason: "Already the same." }] };
const plans: UpcomingServicePlans = { upcoming_id: "sun-1", pinned_id: null, pinned_date: null, plans: [{ id: "sun-1", date: "2026-10-11", title: "Sunday", service_type_id: "type", service_type_name: "Sunday Service" }] };
const order: OrderPreview = { token: "order-token", plan: "Plan: Sunday", moved: 2, message: "", expires_in_seconds: 300, note: "", items: [{ id: "i2", title: "Second Song", item_type: "song", from: 3, to: 2 }, { id: "i3", title: "First Song", item_type: "song", from: 2, to: 3 }] };
const names: TitlePreview = { token: "names-token", plan: "Plan: Sunday", count: 2, message: "", expires_in_seconds: 300, items: [{ item_id: "i2", old: "Holy Forever", new: "Holy Forever (Radio Edit)" }, { item_id: "i3", old: "Goodness of God", new: "Goodness of God (Acoustic)" }] };
const orderDone = (extra: Partial<OrderDone> = {}): OrderDone => ({ outcome: "done", message: "Reordered 2 items in Planning Center and read the plan back in the new order.", moved: 2, order_now: [], ...extra });
const namesDone = (extra: Partial<TitleDone> = {}): TitleDone => ({ outcome: "done", message: "Changed 2 song name(s) in Services to match Playback.", changed: 2, items: [], ...extra });
const KEPT = "The song names were not changed. Planning Center kept the song's own name; change it in Planning Center's song.";
const lengthsDone = () => ready({ planning_center_undo_available: true, planning_center_lengths: { status: "done", message: "Updated 1 songs in Planning Center: Worship 4:05 -> 4:28.", items: [], reload: "verified" } });
const timesBack = () => ready({ planning_center_undo_available: false, planning_center_lengths: { status: "done", message: "Restored 1 songs in Planning Center.", items: [], reload: "verified" } });
beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.previewPlanLengths).mockResolvedValue(lengths);
  vi.mocked(api.getUpcomingServicePlans).mockResolvedValue(plans);
  vi.mocked(api.previewPlanOrder).mockResolvedValue(order);
  vi.mocked(api.previewPlanTitles).mockResolvedValue(names);
  vi.mocked(api.confirmPlanLengths).mockResolvedValue(lengthsDone());
  vi.mocked(api.confirmPlanOrder).mockResolvedValue(orderDone());
  vi.mocked(api.confirmPlanTitles).mockResolvedValue(namesDone());
  vi.mocked(api.getLengthCategories).mockResolvedValue([{ id: "type", name: "Sunday Service" }]);
});
const update = () => screen.getByRole("button", { name: "Update Services" });
const show = (extra: Partial<PlaybackStatusResponse> = {}, props: Partial<Parameters<typeof PlanningCenterLengths>[0]> = {}) => render(<PlanningCenterLengths status={ready(extra)} {...props} />);
const open = async () => { fireEvent.click(update()); return screen.findByRole("dialog"); };
const REORDER = { name: "Also put the plan in Playback's order" };
const NAMES = { name: "Also change the song names in Services to match Playback" };
const withNames = async () => { const dialog = await open(); return { dialog, toggle: await within(dialog).findByRole("switch", NAMES) }; };
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)); });
const confirmButton = (dialog: HTMLElement) => within(dialog).getByRole("button", { name: "Update Services" });
const gone = () => waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
const order_ = (a: unknown, b: unknown) => expect(vi.mocked(a as () => void).mock.invocationCallOrder[0]!).toBeLessThan(vi.mocked(b as () => void).mock.invocationCallOrder[0]!);
/** Open, set the two switches (names on by default? no: off), press Update Services. */
const press = async ({ names: on = true, reorder = true }: { names?: boolean; reorder?: boolean } = {}) => {
  show(); const { dialog, toggle } = await withNames();
  if (on) fireEvent.click(toggle);
  if (!reorder) fireEvent.click(await within(dialog).findByRole("switch", REORDER));
  fireEvent.click(confirmButton(dialog)); await gone();
};

describe("when the names switch is drawn", () => {
  it("it is off, says how many names differ, lists every name old → new, and sits under the reorder switch", async () => {
    show(); const { dialog, toggle } = await withNames();
    expect(toggle).not.toBeChecked();
    expect(within(dialog).getByText(/2 song names differ from Playback\./)).toBeVisible();
    expect(within(dialog).getByText("Holy Forever").closest("li")).toHaveTextContent("Holy Forever → Holy Forever (Radio Edit)");
    expect(within(dialog).getByText("Goodness of God").closest("li")).toHaveTextContent("Goodness of God → Goodness of God (Acoustic)");
    const switches = within(dialog).getAllByRole("switch"); expect(switches).toHaveLength(2); expect(switches[0]).toBe(within(dialog).getByRole("switch", REORDER)); expect(switches[1]).toBe(toggle);
    expect(confirmButton(dialog)).toBeEnabled();
  });
  it("names the plan by the times preview (id, date, service type, title) and asks no `match`", async () => {
    show(); await withNames();
    expect(api.previewPlanTitles).toHaveBeenCalledTimes(1);
    expect(api.previewPlanTitles).toHaveBeenCalledWith({ plan_id: "sun-1", expected_date: "2026-10-11", expected_service_type: "Sunday Service", expected_title: "Sunday" });
  });
  it("it is drawn without the reorder switch when only the names differ (the plan is already in Playback's order)", async () => {
    vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...order, moved: 0 });
    show(); const { dialog } = await withNames();
    expect(within(dialog).queryByRole("switch", REORDER)).not.toBeInTheDocument(); expect(within(dialog).getAllByRole("switch")).toHaveLength(1);
    expect(within(dialog).getByText(/2 song names differ from Playback\./)).toBeVisible();
  });
  it("one name: the singular", async () => {
    vi.mocked(api.previewPlanTitles).mockResolvedValue({ ...names, count: 1, items: [names.items[0]!] });
    show(); const { dialog } = await withNames(); expect(within(dialog).getByText(/1 song name differs from Playback\./)).toBeVisible();
  });
  it("the times are drawn first: a slow names answer neither delays nor blocks them", async () => {
    let answer: (p: TitlePreview) => void = () => undefined;
    vi.mocked(api.previewPlanTitles).mockReturnValue(new Promise(resolve => { answer = resolve; }));
    show(); const dialog = await open();
    expect(within(dialog).getByText(/4:05 → 4:28/)).toBeVisible(); expect(confirmButton(dialog)).toBeEnabled(); expect(within(dialog).queryByRole("switch", NAMES)).not.toBeInTheDocument();
    answer(names); expect(await within(dialog).findByRole("switch", NAMES)).not.toBeChecked();
  });
  it("asks nothing of the names until Update Services is pressed", () => { show(); expect(api.previewPlanTitles).not.toHaveBeenCalled(); });
  it("Cancel changes nothing, and the next time the switch is off again", async () => {
    show(); const { dialog, toggle } = await withNames(); fireEvent.click(toggle); expect(toggle).toBeChecked();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })); await gone();
    expect(api.confirmPlanTitles).not.toHaveBeenCalled(); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
    const again = await open(); expect(await within(again).findByRole("switch", NAMES)).not.toBeChecked();
  });
});

describe("when there is no names switch (and not a word about the names)", () => {
  const nothingAdded = async (dialog: HTMLElement) => {
    await settle();
    expect(within(dialog).queryByRole("switch", NAMES)).not.toBeInTheDocument(); expect(within(dialog).queryByText(/song names? differs?/)).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(within(dialog).getByText(/4:05 → 4:28/)).toBeVisible(); expect(confirmButton(dialog)).toBeEnabled();
  };
  it("every name matches (count 0, no token)", async () => {
    vi.mocked(api.previewPlanTitles).mockResolvedValue({ ...names, token: "", count: 0, items: [], message: "No change needed: the song names already match Playback." });
    show(); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanTitles).toHaveBeenCalledTimes(1);
    fireEvent.click(confirmButton(dialog)); await gone(); expect(api.confirmPlanTitles).not.toHaveBeenCalled();
  });
  it("a Viewer window (no change allowed): the names are never asked", async () => {
    show({}, { canChange: false }); const dialog = await open(); await nothingAdded(dialog);
    expect(api.previewPlanTitles).not.toHaveBeenCalled(); expect(screen.queryByRole("button", { name: "Restore Services" })).not.toBeInTheDocument();
  });
  it.each(["Playback has no setlist for 2026-10-11. Choose one first, or send item_ids_in_order.", "Stop the timer first; the plan is not changed while it is running.", "Planning Center did not allow this change."])("the names check is refused (%s): no switch, no error text, and the order switch is unaffected", async message => {
    vi.mocked(api.previewPlanTitles).mockRejectedValue(new Error(message));
    show(); const dialog = await open(); await nothingAdded(dialog); expect(await within(dialog).findByRole("switch", REORDER)).toBeChecked();
  });
  it("no plan of the preview's category, date and title: the names are not asked", async () => {
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: [{ ...plans.plans[0]!, date: "2026-10-18" }] });
    show(); const dialog = await open(); await nothingAdded(dialog); expect(api.previewPlanTitles).not.toHaveBeenCalled();
  });
  it("a window that stops being allowed to change things loses the switch at once", async () => {
    const view = show(); await withNames();
    view.rerender(<PlanningCenterLengths canChange={false} status={ready()} />);
    expect(screen.queryByRole("switch")).not.toBeInTheDocument(); expect(within(screen.getByRole("dialog")).queryByText(/song names? differs?/)).not.toBeInTheDocument();
  });
  it("a status that stops the update closes the dialog and the switch with it", async () => {
    const view = show(); await withNames(); view.rerender(<PlanningCenterLengths status={ready({ playing: true })} />);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(api.confirmPlanTitles).not.toHaveBeenCalled();
  });
});

describe("Update Services with the names switch: the order of the writes", () => {
  it("off (the default): no names call at all, only what it did before", async () => {
    await press({ names: false });
    expect(api.confirmPlanTitles).not.toHaveBeenCalled(); expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1);
  });
  it("all three on: the order, THEN the names, THEN the times; one line each", async () => {
    await press();
    expect(api.confirmPlanTitles).toHaveBeenCalledWith("names-token");
    order_(api.confirmPlanOrder, api.confirmPlanTitles); order_(api.confirmPlanTitles, api.confirmPlanLengths);
    const lines = screen.getAllByRole("status").map(n => n.textContent);
    expect(lines[0]).toContain("Reordered 2 items"); expect(lines[1]).toContain("Changed 2 song name(s)"); expect(lines[2]).toContain("Updated 1 songs");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
  it("names and times (the reorder switch off): no order call", async () => {
    await press({ reorder: false });
    expect(api.confirmPlanOrder).not.toHaveBeenCalled(); order_(api.confirmPlanTitles, api.confirmPlanLengths);
  });
  it("order and names with no song time change: the times are not written, and the dialog says only those are", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue(noTimes);
    show(); const { dialog, toggle } = await withNames(); fireEvent.click(toggle);
    expect(within(dialog).getByText(/No song time changes, so only the order and the song names are written\./)).toBeVisible();
    fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(api.confirmPlanTitles).toHaveBeenCalledTimes(1); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
  });
  it("only the names to write (no time change, no reorder): the switch on keeps Update Services; off, there is nothing to confirm", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue(noTimes); vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...order, moved: 0 });
    show(); const { dialog, toggle } = await withNames();
    expect(within(dialog).queryByRole("button", { name: "Update Services" })).not.toBeInTheDocument();
    fireEvent.click(toggle); expect(within(dialog).getByText(/No song time changes, so only the song names are written\./)).toBeVisible();
    fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanTitles).toHaveBeenCalledTimes(1); expect(api.confirmPlanOrder).not.toHaveBeenCalled(); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Restore Services" })).toBeEnabled();
  });
  it("the confirm button cannot be pressed twice while it writes", async () => {
    let finish: (d: TitleDone) => void = () => undefined;
    vi.mocked(api.confirmPlanTitles).mockReturnValue(new Promise(resolve => { finish = resolve; }));
    show(); const { dialog, toggle } = await withNames(); fireEvent.click(toggle); const go = confirmButton(dialog);
    fireEvent.click(go); fireEvent.click(go);
    await waitFor(() => expect(api.confirmPlanTitles).toHaveBeenCalledTimes(1)); expect(go).toBeDisabled(); expect(toggle).toBeDisabled();
    finish(namesDone()); await gone();
  });
});

describe("the names step that does not go through never stops the times; the reorder that does not stops everything", () => {
  it("Planning Center kept the song's own name (unchanged): said in words, the times are written all the same, and there is no names Restore to offer", async () => {
    vi.mocked(api.confirmPlanTitles).mockResolvedValue(namesDone({ outcome: "unchanged", changed: 0, message: KEPT }));
    await press({ reorder: false });
    expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1);
    const alert = await screen.findByRole("alert"); expect(alert).toHaveTextContent(KEPT); expect(alert).toHaveTextContent("The song times were updated.");
    expect(screen.queryByText(/Changed 2 song name/)).not.toBeInTheDocument();
    // Restore Services is there for the times only; a press never asks about the names.
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack()); fireEvent.click(screen.getByRole("button", { name: "Restore Services" }));
    await waitFor(() => expect(api.restorePlanLengths).toHaveBeenCalledTimes(1)); expect(api.restorePlanTitles).not.toHaveBeenCalled();
  });
  it("the names step is refused (an error): the alert says the names were not changed, the times are written", async () => {
    vi.mocked(api.confirmPlanTitles).mockRejectedValue(new Error("Planning Center did not allow this change."));
    await press({ reorder: false });
    const alert = await screen.findByRole("alert"); expect(alert).toHaveTextContent("Planning Center did not allow this change. The song names were not changed. The song times were updated.");
    expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1);
  });
  it.each(["The plan changed since this preview. Press Update Services to check it again.", "Preview the names again before changing them."])("a stale names preview (%s) is said plainly and the times still go", async message => {
    vi.mocked(api.confirmPlanTitles).mockRejectedValue(new Error(message));
    await press({ reorder: false });
    expect(await screen.findByRole("alert")).toHaveTextContent("The plan changed since this preview. Press Update Services to check it again. The song names were not changed.");
    expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1);
  });
  it("the names could not be confirmed: an alert, Restore Services is offered for them, the times are written", async () => {
    vi.mocked(api.confirmPlanTitles).mockResolvedValue(namesDone({ outcome: "unconfirmed", changed: 1, message: "Changed 1 of 2 song name(s). For 1 of them Planning Center kept the song's own name; change it in Planning Center's song." }));
    await press({ reorder: false });
    expect(await screen.findByRole("alert")).toHaveTextContent("Planning Center kept the song's own name"); expect(api.confirmPlanLengths).toHaveBeenCalledTimes(1);
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack()); vi.mocked(api.restorePlanTitles).mockResolvedValue({ results: [namesDone({ message: "Put 1 song name(s) back.", changed: 1 })] });
    fireEvent.click(screen.getByRole("button", { name: "Restore Services" })); await screen.findByText("Put 1 song name(s) back.");
  });
  it("a refused reorder stops everything: the names and the times are not written, and the alert says so", async () => {
    vi.mocked(api.confirmPlanOrder).mockRejectedValue(new Error("Planning Center did not allow this change."));
    await press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Planning Center did not allow this change. Nothing was changed.");
    expect(api.confirmPlanTitles).not.toHaveBeenCalled(); expect(api.confirmPlanLengths).not.toHaveBeenCalled(); expect(screen.queryByRole("button", { name: "Restore Services" })).not.toBeInTheDocument();
  });
  it.each([["skipped", "The plan's order was changed since the preview, so it was left as it is."], ["unconfirmed", "Planning Center's answer could not be confirmed. Check the plan."]] as const)("a reorder that ends %s stops the names and the times", async (outcome, message) => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(orderDone({ outcome, moved: 0, message }));
    await press();
    expect(await screen.findByRole("alert")).toHaveTextContent(`${message} The song times were not changed. The song names were not changed.`);
    expect(api.confirmPlanTitles).not.toHaveBeenCalled(); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
  });
  it("the names worked and the times then failed: both facts are said, and Restore Services is there", async () => {
    vi.mocked(api.confirmPlanLengths).mockRejectedValue(new Error("Planning Center did not allow this change."));
    await press({ reorder: false });
    expect(await screen.findByRole("alert")).toHaveTextContent("Planning Center did not allow this change. The song names were changed, but the song times were not. Restore Services puts the song names back.");
    expect(screen.getByRole("button", { name: "Restore Services" })).toBeEnabled();
  });
  it("the order and the names worked and the times then failed: the alert names both", async () => {
    vi.mocked(api.confirmPlanLengths).mockRejectedValue(new Error("No."));
    await press();
    expect(await screen.findByRole("alert")).toHaveTextContent("No. The order and the song names were changed, but the song times were not. Restore Services puts them back.");
  });
  it("the names were kept by Planning Center and the times then failed: nothing of the names to put back is claimed", async () => {
    vi.mocked(api.confirmPlanTitles).mockResolvedValue(namesDone({ outcome: "unchanged", changed: 0, message: KEPT }));
    vi.mocked(api.confirmPlanLengths).mockRejectedValue(new Error("No."));
    await press({ reorder: false });
    const alerts = (await screen.findAllByRole("alert")).map(n => n.textContent);
    expect(alerts.join(" ")).toContain("No. The song times were not changed."); expect(alerts.join(" ")).not.toContain("song names were changed");
  });
});

describe("ONE Restore Services puts back the times, the names and the order", () => {
  const restore = () => screen.getByRole("button", { name: "Restore Services" });
  const back = { results: [namesDone({ message: "Put 2 song name(s) back." })] };
  it("one press: the times first, then the names, then the order; one line each; the button goes", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack()); vi.mocked(api.restorePlanTitles).mockResolvedValue(back);
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [orderDone({ message: "Put the plan's items back in the old order (2 moved)." })] });
    await press(); expect(screen.getAllByRole("button", { name: /Restore/ })).toHaveLength(1); fireEvent.click(restore());
    await screen.findByText("Put the plan's items back in the old order (2 moved)."); expect(screen.getByText("Put 2 song name(s) back.")).toBeVisible(); expect(screen.getByText("Restored 1 songs in Planning Center.")).toBeVisible();
    order_(api.restorePlanLengths, api.restorePlanTitles); order_(api.restorePlanTitles, api.restorePlanOrder);
    expect(screen.queryByRole("button", { name: /Restore/ })).not.toBeInTheDocument(); expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
  it("names only (no times, no reorder): Restore Services is there and asks only about the names", async () => {
    vi.mocked(api.previewPlanLengths).mockResolvedValue(noTimes); vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...order, moved: 0 });
    vi.mocked(api.restorePlanTitles).mockResolvedValue(back);
    show(); const { dialog, toggle } = await withNames(); fireEvent.click(toggle); fireEvent.click(confirmButton(dialog)); await gone();
    fireEvent.click(restore()); await screen.findByText("Put 2 song name(s) back.");
    expect(api.restorePlanLengths).not.toHaveBeenCalled(); expect(api.restorePlanOrder).not.toHaveBeenCalled();
  });
  it("the names cannot be put back: it says so, the times and the order are still put back, and Restore Services stays for the names", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack()); vi.mocked(api.restorePlanTitles).mockRejectedValueOnce(new Error("Stop the timer first; the plan is not changed while it is running."));
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [orderDone({ message: "Order back." })] });
    await press(); fireEvent.click(restore());
    expect(await screen.findByRole("alert")).toHaveTextContent("The song names were not put back: Stop the timer first; the plan is not changed while it is running.");
    expect(screen.getByText("Restored 1 songs in Planning Center.")).toBeVisible(); expect(screen.getByText("Order back.")).toBeVisible(); expect(restore()).toBeEnabled();
    vi.mocked(api.restorePlanTitles).mockResolvedValue(back); fireEvent.click(restore()); await screen.findByText("Put 2 song name(s) back."); expect(api.restorePlanOrder).toHaveBeenCalledTimes(1);
  });
  it("a name a person changed since is left alone and the line says so", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    vi.mocked(api.restorePlanTitles).mockResolvedValue({ results: [namesDone({ outcome: "skipped", changed: 0, message: "The song names were left as they are: they were already the old names, or someone changed them since." })] });
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [orderDone()] });
    await press(); fireEvent.click(restore());
    expect(await screen.findByText(/were left as they are/)).toBeVisible();
  });
  it("a Viewer window is never shown the names part: its Restore only puts the times back", async () => {
    vi.mocked(api.restorePlanLengths).mockResolvedValue(timesBack());
    show({ planning_center_undo_available: true }, { canChange: false }); fireEvent.click(restore());
    await screen.findByText("Restored 1 songs in Planning Center."); expect(api.restorePlanTitles).not.toHaveBeenCalled();
  });
  it("is off while Playback plays", async () => {
    const view = show({ planning_center_undo_available: true }); view.rerender(<PlanningCenterLengths status={ready({ planning_center_undo_available: true, playing: true })} />);
    expect(restore()).toBeDisabled();
  });
});

describe("the lengths are already applied (or the scan has none): the switches are still reachable", () => {
  it.each([[{ lengths_applied: true }, /Planning Center already has these lengths\./], [{ song_lengths: [null] }, /no song lengths in the scan/]] as [Partial<PlaybackStatusResponse>, RegExp][])("%o: the order and names switches show, the times are never written", async (extra, words) => {
    show(extra); const dialog = await open(); expect(within(dialog).getByText(words)).toBeVisible();
    const toggle = await within(dialog).findByRole("switch", NAMES); expect(await within(dialog).findByRole("switch", REORDER)).toBeChecked();
    expect(within(dialog).queryByText("Nothing to update.")).not.toBeInTheDocument();
    fireEvent.click(toggle); expect(within(dialog).getByText(/No song time changes, so only the order and the song names are written\./)).toBeVisible();
    fireEvent.click(confirmButton(dialog)); await gone();
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); order_(api.confirmPlanOrder, api.confirmPlanTitles); expect(api.confirmPlanLengths).not.toHaveBeenCalled();
  });
  it("only names to change: Update Services is offered; with both switches off there is nothing to confirm", async () => {
    vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...order, moved: 0 });
    show({ lengths_applied: true }); const { dialog, toggle } = await withNames();
    expect(within(dialog).queryByRole("button", { name: "Update Services" })).not.toBeInTheDocument(); expect(within(dialog).queryByText("Nothing to update.")).not.toBeInTheDocument();
    fireEvent.click(toggle); expect(confirmButton(dialog)).toBeEnabled();
  });
});
