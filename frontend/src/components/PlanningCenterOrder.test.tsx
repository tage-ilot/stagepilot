import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "../api";
import { playbackStatus } from "../test/playbackFixtures";
import type { OrderDone, OrderPreview, PlaybackStatusResponse, UpcomingServicePlans } from "../types";
import { PlanningCenterOrder } from "./PlanningCenterOrder";
import { orderReason } from "./planningCenterOrderWords";
// Source text of the component and its shared button look, for the narrow-width and reduced-motion rules.
import orderSource from "./PlanningCenterOrder.tsx?raw";
import buttonSource from "./servicesButton.ts?raw";

vi.mock("../api", () => ({ getLengthCategories: vi.fn(), chooseLengthCategory: vi.fn(), getUpcomingServicePlans: vi.fn(), previewPlanOrder: vi.fn(), confirmPlanOrder: vi.fn(), restorePlanOrder: vi.fn() }));

const ready = (extra: Partial<PlaybackStatusResponse> = {}) => playbackStatus({ planning_center_connected: true, captured_at: "2026-10-07T12:00:00Z", song_order: [1, 2], song_lengths: [268, null], discovery: "done", planning_center_update_service_type_id: "type", ...extra });
const plans: UpcomingServicePlans = {
  upcoming_id: "sun-1", pinned_id: null, pinned_date: null,
  plans: [
    { id: "youth-1", date: "2026-10-09", title: "Youth night", service_type_id: "youth", service_type_name: "Youth" },
    { id: "sun-2", date: "2026-10-18", title: "Sunday later", service_type_id: "type", service_type_name: "Sunday Service" },
    { id: "sun-1", date: "2026-10-11", title: "Sunday", service_type_id: "type", service_type_name: "Sunday Service" },
  ],
};
const preview: OrderPreview = {
  token: "preview", plan: "Plan: Sunday, Sunday Service, 2026-10-11", moved: 2, message: "", expires_in_seconds: 300,
  note: "2 of the plan's items are in Playback's setlist; the other 1 keep their places.",
  items: [
    { id: "i1", title: "Welcome", item_type: "item", from: 1, to: 1 },
    { id: "i2", title: "Second Song", item_type: "song", from: 3, to: 2 },
    { id: "i3", title: "First Song", item_type: "song", from: 2, to: 3 },
  ],
};
const done = (extra: Partial<OrderDone> = {}): OrderDone => ({ outcome: "done", message: "Reordered 2 items in Planning Center and read the plan back in the new order.", moved: 2, order_now: ["i1", "i3", "i2"], ...extra });
beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.getUpcomingServicePlans).mockResolvedValue(plans);
  vi.mocked(api.previewPlanOrder).mockResolvedValue(preview);
  vi.mocked(api.getLengthCategories).mockResolvedValue([{ id: "type", name: "Sunday Service" }, { id: "youth", name: "Youth" }]);
});
const reorder = () => screen.getByRole("button", { name: "Reorder Services" });
const show = (extra: Partial<PlaybackStatusResponse> = {}, props: Partial<Parameters<typeof PlanningCenterOrder>[0]> = {}) => render(<PlanningCenterOrder status={ready(extra)} {...props} />);
const open = async () => { fireEvent.click(reorder()); return screen.findByRole("dialog"); };

describe("when Reorder Services is switched off it says why", () => {
  it.each([
    [{ captured_at: null, song_order: [] }, "Press Scan Playback API first to read Playback's order."],
    [{ stale: true }, "Your Playback setlist changed. Scan the setlist again before updating Planning Center."],
    [{ plan_changed: true }, "Your Services plan changed since the last scan. Scan the setlist again before updating Planning Center."],
    [{ discovery: "failed" }, "The song scan failed or was cancelled. Press Scan Playback API again."],
    [{ planning_center_connected: false }, "Connect Services first."],
    [{ playing: true }, "Stop Playback first."],
    [{ discovery: "running" }, "Wait for the song scan to finish."],
  ] as [Partial<PlaybackStatusResponse>, string][])("unavailable with reason %o", (extra, reason) => {
    show(extra);
    expect(reorder()).toBeDisabled(); expect(reorder()).toHaveAttribute("aria-disabled", "true");
    // The tooltip (a disabled button shows none of its own), the screen-reader copy and the visible line all carry the reason.
    expect(reorder().closest("span[title]")).toHaveAttribute("title", reason);
    expect(reorder()).toHaveAccessibleDescription(reason);
    expect(screen.getAllByText(reason).length).toBeGreaterThan(0);
    fireEvent.click(reorder());
    expect(api.getUpcomingServicePlans).not.toHaveBeenCalled(); expect(api.previewPlanOrder).not.toHaveBeenCalled(); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
  });
  it("names the scan button the section shows", () => {
    expect(orderReason(ready({ song_order: [] }), "Scan Playback Library")).toBe("Press Scan Playback Library first to read Playback's order.");
    expect(orderReason(ready())).toBeNull();
  });
  it("is on, with the one hint, when the order is read", () => {
    show(); expect(reorder()).toBeEnabled(); expect(screen.getByText("Put the next service plan in Playback's order.")).toBeVisible();
  });
});

describe("the preview", () => {
  it("makes no request until the button is pressed; then names the next plan of the category in the request body", async () => {
    show(); expect(api.previewPlanOrder).not.toHaveBeenCalled();
    await open();
    expect(api.previewPlanOrder).toHaveBeenCalledTimes(1);
    // Of the Sunday Service plans the earlier date (not the first in the list, not the Youth one).
    expect(api.previewPlanOrder).toHaveBeenCalledWith({ plan_id: "sun-1", expected_date: "2026-10-11", expected_service_type: "Sunday Service", expected_title: "Sunday", match: "playback_order" });
    expect(api.confirmPlanOrder).not.toHaveBeenCalled();
  });
  it("a title longer than the server takes is left out of the request; id, date and service type still name the plan", async () => {
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: [{ ...plans.plans[2]!, title: "T".repeat(121) }] });
    show(); await open();
    expect(api.previewPlanOrder).toHaveBeenCalledWith({ plan_id: "sun-1", expected_date: "2026-10-11", expected_service_type: "Sunday Service", match: "playback_order" });
  });
  it("shows the plan with title, service type and date, and every item's place before and after, and what stays", async () => {
    show(); const dialog = await open();
    expect(within(dialog).getByRole("heading", { name: "Reorder Services?" })).toBeVisible();
    expect(within(dialog).getByText("Plan: Sunday, Sunday Service, 2026-10-11")).toBeVisible();
    expect(within(dialog).getByText(/2 of 3 items move/)).toBeVisible();
    expect(within(dialog).getByText(/the other 1 keep their places/)).toBeVisible();
    const rows = within(dialog).getAllByRole("listitem").map(li => li.textContent);
    expect(rows).toEqual(["Welcome Stays at 1", "Second Song Moves from 3 to 2", "First Song Moves from 2 to 3"]);
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
  });
  it("Cancel writes nothing and hands the focus back to the button", async () => {
    show(); const dialog = await open();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(api.confirmPlanOrder).not.toHaveBeenCalled();
    await waitFor(() => expect(reorder()).toHaveFocus());
  });
  it("Escape closes it the same way", async () => {
    const user = userEvent.setup(); show(); await user.click(reorder()); await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(reorder()).toHaveFocus()); expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
  });
  it("nothing to change: says Planning Center already matches Playback and offers no write", async () => {
    vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...preview, moved: 0, message: "The plan is already in that order.", items: preview.items.map(r => ({ ...r, to: r.from })) });
    show(); const dialog = await open();
    expect(within(dialog).getByText("Planning Center already matches Playback.")).toBeVisible();
    expect(within(dialog).queryByRole("button", { name: "Reorder to match Playback" })).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("listitem")).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeEnabled();
  });
  it("a plan with items Playback does not have lists them in place (the server's note counts them)", async () => {
    vi.mocked(api.previewPlanOrder).mockResolvedValue({ ...preview, moved: 1, note: "1 of the plan's items are in Playback's setlist; the other 2 keep their places.", items: [{ id: "a", title: "Only In Plan", item_type: "song", from: 1, to: 1 }, { id: "b", title: "Announcements", item_type: "item", from: 2, to: 2 }, { id: "c", title: "Matched", item_type: "song", from: 3, to: 3 }] });
    show(); const dialog = await open();
    expect(within(dialog).getByText(/the other 2 keep their places/)).toBeVisible();
    expect(within(dialog).getByText("Only In Plan").parentElement).toHaveTextContent("Stays at 1");
  });
  it("a long list scrolls inside the dialog and long titles wrap", async () => {
    show(); const dialog = await open();
    const list = within(dialog).getByRole("list"); expect(list.className).toContain("overflow-y-auto"); expect(list.className).toContain("max-h-");
    expect(within(dialog).getAllByRole("listitem")[0]!.className).toContain("break-words");
  });
  it("playing or a setlist change closes an open preview and switches the button off", async () => {
    const view = show(); await open();
    view.rerender(<PlanningCenterOrder status={ready({ stale: true })} />);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(reorder()).toBeDisabled(); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
  });
  it("a new scan makes the button available again", () => {
    const view = show({ plan_changed: true }); expect(reorder()).toBeDisabled();
    view.rerender(<PlanningCenterOrder status={ready({ plan_changed: false, captured_at: "2026-10-08T12:00:00Z" })} />);
    expect(reorder()).toBeEnabled();
  });
});

describe("the preview is refused", () => {
  it.each([
    "Stop the timer first; the plan is not changed while it is running.",
    "Playback started; stop it before changing the plan.",
    "Playback has no setlist for 2026-10-11. Choose one first, or send item_ids_in_order.",
    "Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan.",
    "That plan is dated 2026-10-12, not 2026-10-11. Nothing was changed.",
  ])("with %s: said in words, no dialog, nothing written", async message => {
    vi.mocked(api.previewPlanOrder).mockRejectedValueOnce(new Error(message)); show(); fireEvent.click(reorder());
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(api.confirmPlanOrder).not.toHaveBeenCalled();
    fireEvent.click(reorder()); await screen.findByRole("dialog"); expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
  it("no upcoming plan in the category: says so and asks nothing of Planning Center", async () => {
    vi.mocked(api.getUpcomingServicePlans).mockResolvedValue({ ...plans, plans: plans.plans.filter(p => p.service_type_id === "youth") });
    show(); fireEvent.click(reorder()); expect(await screen.findByRole("alert")).toHaveTextContent("No upcoming plan in this category.");
    expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it("no category chosen: asks for one; the loaded plan's category is the fallback", async () => {
    const view = show({ planning_center_update_service_type_id: null }); fireEvent.click(reorder());
    expect(await screen.findByRole("alert")).toHaveTextContent("Choose a service plan category first."); expect(api.previewPlanOrder).not.toHaveBeenCalled();
    view.unmount();
    show({ planning_center_update_service_type_id: null }, { fallbackServiceTypeId: "youth" }); await open();
    expect(api.previewPlanOrder).toHaveBeenCalledWith(expect.objectContaining({ plan_id: "youth-1", expected_date: "2026-10-09" }));
  });
});

describe("confirm, result and restore", () => {
  it("one confirmation sends the preview's token; the result line and Restore appear; Restore puts it back and goes", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done());
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ message: "Put the old order back in Planning Center (2 items).", moved: 2 })] });
    show(); expect(screen.queryByRole("button", { name: "Restore Services order" })).not.toBeInTheDocument();
    const dialog = await open();
    fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(api.confirmPlanOrder).toHaveBeenCalledWith("preview");
    expect(screen.getByRole("status")).toHaveTextContent("Reordered 2 items in Planning Center and read the plan back in the new order.");
    fireEvent.click(screen.getByRole("button", { name: "Restore Services order" }));
    await screen.findByText("Put the old order back in Planning Center (2 items).");
    expect(api.restorePlanOrder).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("button", { name: "Restore Services order" })).not.toBeInTheDocument();
  });
  it("the confirm button cannot be pressed twice while it writes", async () => {
    let finish: (d: OrderDone) => void = () => undefined;
    vi.mocked(api.confirmPlanOrder).mockReturnValue(new Promise(resolve => { finish = resolve; }));
    show(); const dialog = await open(); const go = within(dialog).getByRole("button", { name: "Reorder to match Playback" });
    fireEvent.click(go); fireEvent.click(go);
    expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1); expect(go).toBeDisabled(); expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeDisabled();
    finish(done()); await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });
  it("the plan changed since the preview (Stale): says so in plain words, writes nothing more, and a new press looks again", async () => {
    vi.mocked(api.confirmPlanOrder).mockRejectedValueOnce(new Error("The plan's items changed since this was checked. Check the plan and ask again."));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The plan changed since this preview. Press Reorder Services to check it again.");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(api.confirmPlanOrder).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("button", { name: "Restore Services order" })).not.toBeInTheDocument();
    await waitFor(() => expect(reorder()).toHaveFocus());
    fireEvent.click(reorder()); await screen.findByRole("dialog"); expect(api.previewPlanOrder).toHaveBeenCalledTimes(2);
  });
  it("an old or used preview reads the same", async () => {
    vi.mocked(api.confirmPlanOrder).mockRejectedValueOnce(new Error("Preview the order again before changing it."));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The plan changed since this preview.");
  });
  it("Planning Center refuses the write: the reason is shown and there is nothing to restore", async () => {
    const denied = "Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan.";
    vi.mocked(api.confirmPlanOrder).mockRejectedValueOnce(new Error(denied));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(denied);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument(); expect(screen.queryByRole("button", { name: "Restore Services order" })).not.toBeInTheDocument();
  });
  it("the timer started or the plan went live between preview and confirm: refused with its reason", async () => {
    const why = "Stop the timer first; the plan is not changed while it is running.";
    vi.mocked(api.confirmPlanOrder).mockRejectedValueOnce(new Error(why));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(why); expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
  it("an answer that could not be confirmed is an alert and still offers Restore", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done({ outcome: "unconfirmed", message: "Planning Center's answer could not be confirmed. Check the plan." }));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("could not be confirmed"); expect(screen.getByRole("button", { name: "Restore Services order" })).toBeEnabled();
  });
  it("nothing needed writing after all: the line says so and there is nothing to restore", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done({ outcome: "unchanged", moved: 0, message: "The plan is already in that order; nothing was written." }));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    expect(await screen.findByRole("status")).toHaveTextContent("nothing was written"); expect(screen.queryByRole("button", { name: "Restore Services order" })).not.toBeInTheDocument();
  });
  it("Restore left the plan alone because a person changed it since: shows that, and goes", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done());
    vi.mocked(api.restorePlanOrder).mockResolvedValue({ results: [done({ outcome: "skipped", moved: 0, message: "The plan's order was changed since, so it was left as it is." })] });
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    fireEvent.click(await screen.findByRole("button", { name: "Restore Services order" }));
    expect(await screen.findByText("The plan's order was changed since, so it was left as it is.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Restore Services order" })).not.toBeInTheDocument();
  });
  it("Restore refused (a timer is running): the reason shows and Restore stays", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done());
    vi.mocked(api.restorePlanOrder).mockRejectedValueOnce(new Error("Stop the timer first; the plan is not changed while it is running."));
    show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    fireEvent.click(await screen.findByRole("button", { name: "Restore Services order" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Stop the timer first"); expect(screen.getByRole("button", { name: "Restore Services order" })).toBeEnabled();
  });
  it("Restore is off while Playback plays", async () => {
    vi.mocked(api.confirmPlanOrder).mockResolvedValue(done());
    const view = show(); const dialog = await open(); fireEvent.click(within(dialog).getByRole("button", { name: "Reorder to match Playback" }));
    await screen.findByRole("button", { name: "Restore Services order" });
    view.rerender(<PlanningCenterOrder status={ready({ playing: true })} />);
    expect(screen.getByRole("button", { name: "Restore Services order" })).toBeDisabled();
  });
});

describe("the category picker (the same one as Update Services)", () => {
  it("arrows, Enter saves the choice at once, Escape returns focus, the next preview uses the new category", async () => {
    const user = userEvent.setup(); const onStatus = vi.fn();
    vi.mocked(api.chooseLengthCategory).mockResolvedValue(ready({ planning_center_update_service_type_id: "youth" }));
    const view = render(<PlanningCenterOrder status={ready()} onStatus={onStatus} />);
    const arrow = screen.getByRole("button", { name: "Choose service plan category for the order" }); await user.click(arrow);
    const menu = await screen.findByRole("menu"); await waitFor(() => expect(within(menu).getAllByRole("menuitemradio")[0]).toHaveFocus());
    await user.keyboard("{ArrowDown}{Enter}");
    await waitFor(() => expect(api.chooseLengthCategory).toHaveBeenCalledWith("youth")); await waitFor(() => expect(arrow).toHaveFocus()); expect(onStatus).toHaveBeenCalled();
    view.rerender(<PlanningCenterOrder status={ready({ planning_center_update_service_type_id: "youth" })} onStatus={onStatus} />);
    await user.click(arrow); await screen.findByRole("menu"); expect(screen.getByRole("menuitemradio", { name: "✓ Youth" })).toHaveAttribute("aria-checked", "true");
    await user.keyboard("{Escape}"); expect(screen.queryByRole("menu")).not.toBeInTheDocument(); expect(arrow).toHaveFocus();
    await open(); expect(api.previewPlanOrder).toHaveBeenCalledWith(expect.objectContaining({ plan_id: "youth-1", expected_service_type: "Youth" }));
  });
  it("ArrowDown on the arrow opens the menu", async () => {
    show(); const arrow = screen.getByRole("button", { name: "Choose service plan category for the order" }); arrow.focus(); fireEvent.keyDown(arrow, { key: "ArrowDown" });
    expect(await screen.findByRole("menu")).toBeVisible(); expect(arrow).toHaveAttribute("aria-expanded", "true");
  });
  it("the arrow is off without Services", () => {
    show({ planning_center_connected: false }); expect(screen.getByRole("button", { name: "Choose service plan category for the order" })).toBeDisabled();
  });
});

describe("a Viewer window, a narrow screen, reduced motion", () => {
  it("a window that may not change anything shows no action, no menu and asks nothing", () => {
    const { container } = show({}, { canChange: false });
    expect(container).toBeEmptyDOMElement(); expect(screen.queryByRole("button")).not.toBeInTheDocument();
    expect(api.getLengthCategories).not.toHaveBeenCalled(); expect(api.getUpcomingServicePlans).not.toHaveBeenCalled(); expect(api.previewPlanOrder).not.toHaveBeenCalled();
  });
  it("keeps 44px touch targets and wraps long words so nothing runs off a narrow screen", () => {
    expect(orderSource).toContain("coarse:min-w-ds-touch-target"); expect(buttonSource).toContain("min-h-ds-touch-target"); expect(buttonSource).toContain("touch-manipulation");
    expect(orderSource).toContain("min-w-0"); expect(orderSource).toContain("max-w-full"); expect(orderSource.match(/break-words/g)!.length).toBeGreaterThanOrEqual(4);
  });
  it("has no motion of its own that reduced motion does not switch off", () => {
    expect(buttonSource).toContain("motion-reduce:transition-none");
    expect(orderSource).not.toMatch(/animate-|duration-|transition/);
  });
});
