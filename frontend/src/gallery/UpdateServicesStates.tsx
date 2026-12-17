import { PlanningCenterLengths } from "../components/PlanningCenterLengths";
import type { UpcomingServicePlans } from "../types";
import { playbackOf } from "./fixtures";
import { Fresh, Scripted, type Step } from "./Scripted";
import type { SampleState } from "./StateCard";

// Update Services with the reorder inside its dialog. The Song order section's one Services button: the category, a preview of every song time,
// and (only when the plan is not in Playback's order) a switch, on, that also puts the plan in that order; the order is written first.
// Every state is reached by pressing the real buttons. The made-up answers (madeUpApi.ts) follow the plan's id: the sample's list of services names it.
const READY = { song_order: [101, 102, 103, 104], song_lengths: [312, 251, null, 190], song_count: 4, plan_song_count: 4, captured_at: "2026-11-22T07:30:00Z", order_source: "library" as const, order_library_note: null, planning_center_connected: true, planning_center_update_service_type_id: "42", planning_center_undo_available: false };
/** The one plan the made-up times preview names; the sample's list of services holds it under the id that picks the made-up order answer. */
const listing = (id: string) => async (): Promise<UpcomingServicePlans> => ({ upcoming_id: id, pinned_id: null, pinned_date: null, plans: [{ id, date: "2026-11-22", title: "Sunday Morning", service_type_id: "42", service_type_name: "Weekend Services" }] });
const LISTS = { order: listing("g-order"), nothing: listing("g-order-none"), unreadable: listing("g-order-fails"), refused: listing("g-reorder-fails"), namesOnly: listing("g-names"), namesFail: listing("g-names-fails"), kept: listing("g-names-kept") };
// The dialog covers the sample, not the whole page: a transformed box is the containing block of its fixed children.
const framed = (children: React.ReactNode) => <div className="relative min-h-[44rem]" style={{ transform: "translateZ(0)" }}>{children}</div>;
const sample = (list: keyof typeof LISTS, steps: Step[], over: Parameters<typeof playbackOf>[0] = {}, canChange = true) => (
  <Fresh><Scripted patient steps={steps}>{framed(<PlanningCenterLengths canChange={canChange} loadPlans={LISTS[list]} status={playbackOf({ ...READY, ...over })} />)}</Scripted></Fresh>
);
const OPEN: Step[] = [{ press: "Update Services" }];
const WITH_SWITCH: Step[] = [...OPEN, { see: "Also put the plan in Playback's order" }];
const BOTH: Step[] = [...WITH_SWITCH, { dialog: "Update Services" }];
// The second switch: the song names in Services changed to Playback's. It starts off; it is drawn only when at least one name differs.
const NAMES_SWITCH = "Also change the song names in Services to match Playback";
const WITH_NAMES: Step[] = [...OPEN, { see: NAMES_SWITCH }];
const ALL: Step[] = [...WITH_NAMES, { check: NAMES_SWITCH }, { dialog: "Update Services" }];

export const updateServicesStates: SampleState[] = [
  { id: "ready", label: "Update Services: ready", look: "ONE Services button with its category arrow. There is no Reorder Services button. Nothing is asked of Planning Center until it is pressed.", render: () => sample("order", []) },
  { id: "toggle-on", label: "The dialog with the reorder switch (on)", look: "Update Services?: the plan named, every song time old → new, then under them the switch Also put the plan in Playback's order, on, N of M items move, and the items that move (from → to). The button is still Update Services; nothing is written yet.", render: () => sample("order", WITH_SWITCH) },
  { id: "toggle-off", label: "The dialog with the switch off", look: "Switch off: Update Services writes the song times only, as before. The list of items that move stays so the person sees what the switch would do.", render: () => sample("order", [...WITH_SWITCH, { check: "Also put the plan" }]) },
  { id: "no-toggle-nothing", label: "No switch: the plan is already in Playback's order", look: "Exactly the dialog Update Services always had: the song times and the two buttons. Not a word about the order, not even an off switch.", render: () => sample("nothing", OPEN) },
  { id: "no-toggle-failed", label: "No switch: the order could not be checked", look: "The same dialog with no switch, no mention and no error line: the song times work as before.", render: () => sample("unreadable", OPEN) },
  { id: "no-toggle-viewer", label: "No switch: a Viewer window", look: "A window that may not change anything is never offered the reorder, so its Restore Services only ever puts back the song times.", render: () => sample("order", OPEN, {}, false) },
  { id: "done", label: "Both written: the order, then the times", look: "The dialog is gone; two lines say what was done, the order first, and ONE Restore Services button, for everything this Update Services changed.", render: () => sample("order", BOTH) },
  { id: "restored", label: "Restore Services: both put back", look: "After the one Restore Services: a line each says the song times and the old order are back, and the button is gone.", render: () => sample("order", [...BOTH, { press: "Restore Services" }]) },
  { id: "names-off", label: "The dialog with the song names switch (off)", look: "Under the reorder switch: Also change the song names in Services to match Playback, OFF, how many names differ, and every name old → new. Nothing is written for it unless the person turns it on.", render: () => sample("order", WITH_NAMES) },
  { id: "names-on", label: "The song names switch on", look: "Same list; the switch is on, so Update Services also changes those names (after the order, before the times).", render: () => sample("order", [...WITH_NAMES, { check: NAMES_SWITCH }]) },
  { id: "names-only", label: "Only the names differ: no reorder switch", look: "The plan is already in Playback's order, but two names differ: the dialog shows the song times and the names switch (off), and not a word about the order.", render: () => sample("namesOnly", WITH_NAMES) },
  { id: "no-names-nothing", label: "No names switch: every name already matches", look: "The dialog with no names switch (same as no-toggle-nothing): the song times only.", render: () => sample("nothing", OPEN) },
  { id: "no-names-failed", label: "No names switch: the names could not be checked", look: "The reorder switch is there, the names switch is not, and no error line says why: the song times work as before.", render: () => sample("namesFail", [...WITH_SWITCH]) },
  { id: "names-done", label: "Order, names, then the times written", look: "Three lines in order: the order, the song names, the song times, and ONE Restore Services button for all of it.", render: () => sample("order", ALL) },
  { id: "names-kept", label: "Planning Center kept the song's own name", look: "The names line says in words that Planning Center kept the song's own name and where to change it; the song times were updated all the same, and the line says so. No names were changed.", render: () => sample("kept", ALL) },
  { id: "names-restored", label: "Restore Services: times, names and order back", look: "After the one Restore Services: a line each says the song times, the song names and the order are back, and the button is gone.", render: () => sample("order", [...ALL, { press: "Restore Services" }]) },
  { id: "lengths-done", label: "The song times are already in Planning Center: the switches stay reachable", look: "Update Services is still enabled. The dialog says plainly that Planning Center already has these lengths (no time rows), and still shows the order and song names switches that have work.", render: () => sample("order", [...WITH_NAMES], { lengths_applied: true }) },
  { id: "reorder-failed", label: "The reorder was refused: the song times are untouched", look: "One alert line says what Planning Center said and that nothing was changed. The dialog is gone (both previews were used); no Restore Services button, because nothing was written.", render: () => sample("refused", BOTH) },
];
