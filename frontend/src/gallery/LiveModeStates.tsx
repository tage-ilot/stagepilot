import { LiveModeSwitch } from "../components/LiveModeSwitch";
import type { LiveModeState, LiveModeStatus } from "../liveMode";
import type { SampleState } from "./StateCard";

const nothing = () => undefined;
const status = (state: LiveModeState, text = "", notes: string[] = []): LiveModeStatus => ({ enabled: state !== "off", state, text, notes });
const draw = (value: LiveModeStatus, error: string | null = null) => () => <LiveModeSwitch live={{ status: value, error, pending: false, setEnabled: nothing }} />;

export const liveModeStates: SampleState[] = [
  { id: "off", label: "Off (as it comes)", look: "The switch with its words and nothing under it.", render: draw(status("off")) },
  { id: "waiting", label: "Waiting for Playback to stop", look: "One line under the switch, with the mark for waiting.", render: draw(status("waiting", "Waiting for Playback to stop. Lengths go to Planning Center at 1:40 AM.")) },
  { id: "working", label: "Adding songs", look: "The same line counts the songs.", render: draw(status("working", "Adding 2 of 4 to ProPresenter.")) },
  { id: "ready", label: "Ready", look: "The success mark; the line also says when the lengths go to Planning Center.", render: draw(status("ready", "Ready: 4 songs in ProPresenter. Lengths go to Planning Center at 1:40 AM.")) },
  {
    id: "needs-person", label: "Something needs a person", look: "The line keeps saying what is done; what to look at is listed under it in the warning colour, one short sentence each.",
    render: draw(status("needs_person", "Ready: 3 songs in ProPresenter. Lengths go to Planning Center at 1:40 AM.", [
      "\u201cMeadow\u201d is in the service plan but not in Playback\u2019s setlist.",
      "StagePilot can\u2019t read the key \u201cH\u201d of \u201cHarbour\u201d. Its chords stay in the key of the song\u2019s file.",
    ])),
  },
  { id: "error", label: "The switch could not be saved", look: "The danger line under the switch; the switch keeps its saved state.", render: draw(status("off"), "The switch could not be saved.") },
];
