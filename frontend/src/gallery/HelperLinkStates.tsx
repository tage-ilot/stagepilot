import { HelperBusyContext, helperBusyReason } from "../components/helperBusy";
import { lightkeyBoxProps, playbackBoxProps, proPresenterBoxProps } from "../components/helperBoxProps";
import { HelperSetupBox } from "../components/sections";
import { Scripted } from "./Scripted";
import { libraryController, libraryOf, lightkeyOf, linkController, linkOf } from "./fixtures";
import type { SampleState } from "./StateCard";

/** What a Library Link 0.6.2 says about its open files. */
const RESOURCES = { open_files: 40, file_limit: 4096, restarts_24h: 0, summary: "Open files 40 of 4096" };
const GAVE_UP = { mode: "manual" as const, version: "0.6.2", message: "The Library Link could not update itself. Run the setup command on the Playback computer to update it." };

const library = (over: Parameters<typeof libraryOf>[1] = {}, state: "ready" | "outdated" = "ready") => (
  <HelperSetupBox {...playbackBoxProps(libraryController(libraryOf(state, { restart: true, resources: RESOURCES, ...over })), true)} />
);

/**
 * The two buttons a person has for a helper link, the same two an AI has (Restart; Try the update again). Each state is the REAL setup box with
 * made-up data; running, done and failed are reached by pressing the real button against the gallery's made-up answers.
 */
export const helperLinkStates: SampleState[] = [
  { id: "shown", label: "Restart, in the quiet box", look: "The helper answers and says it can restart: one Restart button under the helper's own line about open files. No result line yet.", render: () => library() },
  { id: "no-restart", label: "A helper that cannot restart (older)", look: "Nothing is drawn: no button, no line. The helper is older than 0.6.2.", render: () => <HelperSetupBox {...playbackBoxProps(libraryController(libraryOf("ready", { version: "0.6.1" })), true)} /> },
  { id: "both", label: "StagePilot gave up updating it", look: "The update is manual and the helper can update itself: Restart and Try the update again, beside the plain sentence and the setup command.", render: () => library({ update: GAVE_UP, updater: true }, "outdated") },
  { id: "disabled-playing", label: "Something is playing: both held", look: "Both buttons are disabled; the sentence under them is the one an AI is given for the same reason.", render: () => (
    <HelperBusyContext.Provider value={helperBusyReason(true, false)}>{library({ update: GAVE_UP, updater: true }, "outdated")}</HelperBusyContext.Provider>
  ) },
  { id: "running", label: "Restarting", look: "Restart was pressed: the button says Restarting\u2026 and both are held until the helper answers or a minute has passed.", render: () => (
    <Scripted steps={[{ press: "Restart" }]}><HelperSetupBox {...lightkeyBoxProps(lightkeyOf({ helper: { version: "0.6.2", outdated: false, updater: true, restart: true, resources: RESOURCES } }))} /></Scripted>
  ) },
  { id: "done", label: "Restarted: it answers again", look: "One plain line in the success colour says it restarted, how long it took and which version answers.", render: () => <Scripted steps={[{ press: "Restart" }]}>{library()}</Scripted> },
  { id: "failed", label: "Refused or not accepted", look: "One line in the error colour with the reason the helper or StagePilot gave.", render: () => (
    <Scripted steps={[{ press: "Restart" }]}><HelperSetupBox {...proPresenterBoxProps(linkController(linkOf("ready", { restart: true })), true)} /></Scripted>
  ) },
  { id: "update-not-done", label: "Try the update again: not now", look: "Try the update again was pressed: one warning line says the first reason it was not sent.", render: () => (
    <Scripted steps={[{ press: "Try the update again" }]}>{library({ update: GAVE_UP, updater: true }, "outdated")}</Scripted>
  ) },
];
