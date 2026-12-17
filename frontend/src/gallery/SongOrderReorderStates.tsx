import { PlaybackApiPanel } from "../components/PlaybackApiPanel";
import { galleryServicePlans } from "./servicePlanSample";
import { libraryController, libraryOf, playbackController, playbackOf } from "./fixtures";
import { Fresh, Scripted } from "./Scripted";
import type { SampleState } from "./StateCard";

// The Song order section's second Services button: Reorder Services (put the next plan in Playback's order). Same steps as Update Services:
// the category, a preview of every place before and after, Confirm, one result line, Restore.
const read = () => undefined;
const ORDER = { song_order: [101, 102, 103, 104], song_count: 4, plan_song_count: 4, captured_at: "2026-11-22T07:30:00Z", order_source: "library" as const, order_library_note: null };
const READY = { ...ORDER, planning_center_connected: true, planning_center_update_service_type_id: galleryServicePlans()[0]!.service_type_id };
const library = libraryController(libraryOf("ready"));
const panel = (over: Parameters<typeof playbackOf>[0] = {}, lib = library) => <PlaybackApiPanel library={lib} playback={playbackController(playbackOf({ ...READY, ...over }), { refreshFromLibrary: read })} />;
// The dialog covers the sample, not the whole page: a transformed box is the containing block of its fixed children.
const framed = (children: React.ReactNode) => <div className="relative min-h-[40rem]" style={{ transform: "translateZ(0)" }}>{children}</div>;
const scripted = (steps: Parameters<typeof Scripted>[0]["steps"], over: Parameters<typeof playbackOf>[0] = {}) => <Fresh><Scripted patient steps={steps}>{framed(panel(over))}</Scripted></Fresh>;

export const songOrderReorderStates: SampleState[] = [
  { id: "ready", label: "Reorder Services: ready", look: "Beside Update Services: one tinted button, Reorder Services, with its category arrow, and the one hint under it. Nothing is asked of Planning Center until it is pressed.", render: () => panel() },
  { id: "off-no-order", label: "Greyed out: no order read yet", look: "Drawn and not pressable. Hover it (or listen with a screen reader): Press Scan Playback Library first to read Playback's order.", render: () => panel({ song_order: [], song_count: 0, captured_at: null, order_source: "none" }) },
  { id: "off-playing", label: "Greyed out: Playback is playing", look: "The plan is not changed while a song plays: greyed out with Stop Playback first.", render: () => panel({ playing: true }) },
  { id: "off-changed", label: "Greyed out: the plan or setlist changed since the scan", look: "The one plain line says to scan again; the button stays greyed out until a new scan.", render: () => panel({ plan_changed: true }) },
  { id: "viewer", label: "A Viewer window: no action", look: "Neither Reorder Services nor its arrow is drawn: a Viewer can look, never change.", render: () => panel({}, { ...libraryController(libraryOf("ready")), canPair: false }) },
  { id: "preview", label: "Reorder Services: the preview", look: "The dialog: Reorder Services?, the plan named (title, service type, date), how many items move and which keep their places, then every item with Stays at N or Moves from N to M. Reorder to match Playback and Cancel; nothing is written yet.", render: () => scripted([{ press: "Reorder Services" }]) },
  { id: "done", label: "Reorder Services: done", look: "The dialog is gone; one line says what was done and read back, and one Restore Services order button puts the old order back.", render: () => scripted([{ press: "Reorder Services" }, { press: "Reorder to match Playback" }]) },
  { id: "restored", label: "Reorder Services: restored", look: "After Restore Services order: the line says the old order is back and the Restore button is gone.", render: () => scripted([{ press: "Reorder Services" }, { press: "Reorder to match Playback" }, { press: "Restore Services order" }]) },
];
