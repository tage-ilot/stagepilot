import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as api from "../api";
import type { AddSongsOffer, AddSongsSongResult } from "../propresenterLink";
import { libraryController, libraryPlan, librarySong, librarySongOf } from "../test/libraryFixtures";
import { addPlan, addSong, helperStatus, jobOf, linkController, playlists, report, result } from "../test/propresenterLinkFixtures";
import { PresenterLinkSection } from "./PresenterLinkSection";
import { PRESENTER_LINK_OPEN_KEY } from "./proPresenterLinkState";

vi.mock("../api", async (original) => ({
  ...(await original<typeof import("../api")>()),
  getProPresenterPlaylists: vi.fn(),
  lookupAddSongsTitles: vi.fn(),
  previewAddSongs: vi.fn(),
  applyAddSongs: vi.fn(),
  getAddSongsJob: vi.fn(),
  getAddSongsSongFiles: vi.fn(),
}));

// The Sunday run of the rig: I Thank God (Playback 28708; ProPresenter's file of that title says 18885), Goodness of God, Father's House.
const TITLES = ["I Thank God", "Goodness of God", "Fathers House"];
const IDS = [28708, 11699, 4004];
const REF = ["2000001", "2000002", "2000003"];
const plan = () => libraryPlan(TITLES.map((title, i) => librarySongOf(title, i + 1, { library: librarySong({ title, position: i + 1, setlist_song_id: 2000001 + i, content_id: IDS[i]!, key: "Eb", arrangement: "Default", sections: [{ name: "Verse 1", start: 0, end: 1 }, { name: "Chorus", start: 1, end: 2 }] }) })));

const SAME_TITLE: AddSongsOffer = {
  default: "same_title",
  text: "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names.",
  source: "Songs / I Thank God.pro", other_id: 18885, file: "I Thank God (1)",
};
const NONE: AddSongsOffer = { default: null, text: "No other ProPresenter song maps every section of Playback by its name. Try the import again, pick another ProPresenter song, or skip this song.", source: null, other_id: null, file: null };

const waiting = (over: Partial<AddSongsSongResult> = {}): AddSongsSongResult => ({
  ...result(REF[0]!, TITLES[0]!, "needs_choice", "ProPresenter's Search found no single song for MultiTracks number 28708."),
  file: null, code: "search_empty", do_this: "Check the MultiTracks login in ProPresenter's Search, or press Continue to use the default.", offer: SAME_TITLE, ...over,
});
const sunday = (first: AddSongsSongResult = waiting(), over = {}) => report({
  message: "2 added, 1 needs your choice. Added 2 song(s) to the playlist \"Sunday Morning Service\" and read it back: all as planned.",
  songs: [first, result(REF[1]!, TITLES[1]!, "added"), result(REF[2]!, TITLES[2]!, "added")], ...over,
});
const done = (r: ReturnType<typeof report>) => jobOf({ state: "done", report: r });
const allAdded = () => report({ songs: [{ ...result(REF[0]!, TITLES[0]!, "added", "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names."), via: "same_title" as const }, result(REF[1]!, TITLES[1]!, "already_there"), result(REF[2]!, TITLES[2]!, "already_there")] });

const clean = () => addPlan(TITLES.map((title, i) => addSong({ ref_id: REF[i]!, title, content_id: IDS[i]! })));
const ADD = { name: "Import songs to ProPresenter" };

async function runUntilResult(first: ReturnType<typeof report>) {
  vi.mocked(api.previewAddSongs).mockResolvedValue(clean());
  vi.mocked(api.getAddSongsJob).mockResolvedValue(done(first));
  const user = userEvent.setup();
  render(<PresenterLinkSection library={libraryController("ready", { plan: plan() })} link={linkController(helperStatus("ready"))} plan={null} playing={false} />);
  await screen.findByRole("option", { name: "Sunday Morning Service" });
  await user.selectOptions(screen.getByLabelText("Playlist"), "PL-SUNDAY");
  await user.click(screen.getByRole("button", ADD));
  await screen.findByTestId("add-songs-result");
  return user;
}
const row = (title: string) => screen.getAllByTestId("add-songs-result-song").find((li) => within(li).queryByText(title) !== null)!;

beforeEach(() => {
  window.localStorage.clear();
  window.localStorage.setItem(PRESENTER_LINK_OPEN_KEY, "true");
  vi.mocked(api.getProPresenterPlaylists).mockResolvedValue({ playlists: playlists() });
  vi.mocked(api.lookupAddSongsTitles).mockImplementation(async (titles) => ({ titles: titles.map((title) => ({ title, state: "found" as const })) }));
  vi.mocked(api.applyAddSongs).mockResolvedValue({ job_id: "fedcba9876543210fedcba9876543210", plan_id: "p", state: "running" });
  vi.mocked(api.getAddSongsSongFiles).mockResolvedValue({ files: ["Songs / Firm Foundation.pro", "Songs / I Thank God.pro", "Songs / Other Song.pro"] });
});
afterEach(() => { cleanup(); vi.clearAllMocks(); window.localStorage.clear(); });

describe("a song that needs a choice does not stop the others", () => {
  it("says what was done and what waits, in the heading and the counts", async () => {
    await runUntilResult(sunday());
    const result = screen.getByTestId("add-songs-result");
    expect(within(result).getByRole("heading", { level: 3 })).toHaveTextContent("2 added, 1 needs your choice");
    expect(within(row("Goodness of God")).getByText("Added")).toBeInTheDocument();
    expect(within(row("Fathers House")).getByText("Added")).toBeInTheDocument();
    expect(within(row("I Thank God")).getByText("Needs your choice")).toBeInTheDocument();
    // The summary beside the section's heading says it too, and never "Stopped".
    expect(screen.getByTestId("presenter-link-summary")).toHaveTextContent("2 added, 1 needs your choice");
    expect(screen.queryByText(/Stopped/)).toBeNull();
  });

  it("shows the real reason, one Do this line, the pre-selected default first and the three ways out", async () => {
    await runUntilResult(sunday());
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    expect(within(choice).getByTestId("add-songs-reason-text")).toHaveTextContent("found no single song for MultiTracks number 28708");
    expect(within(choice).getByTestId("add-songs-do-this")).toHaveTextContent("Do this: Check the MultiTracks login");
    const radios = within(choice).getAllByRole("radio");
    expect(radios.map((radio) => (radio as HTMLInputElement).value)).toEqual(["default", "retry", "pick", "skip"]);
    expect(radios[0]).toBeChecked();
    expect(within(choice).getByTestId("add-songs-way-default-hint")).toHaveTextContent("Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names.");
    expect(within(choice).getByLabelText(/Try the import again/)).toBeInTheDocument();
    expect(within(choice).getByLabelText(/Pick another ProPresenter song/)).toBeInTheDocument();
    expect(within(choice).getByLabelText(/Skip this song/)).toBeInTheDocument();
    expect(within(choice).getByTestId("add-songs-way-skip-hint")).toHaveTextContent("Add it by hand in ProPresenter.");
    expect(within(choice).getByRole("button", { name: "Continue" })).toBeEnabled();
    // Only the song that needs a choice has the panel.
    expect(screen.getAllByTestId("add-songs-choice")).toHaveLength(1);
  });

  it("Continue asks for the default through a second preview and apply, and all three are in the playlist at the end", async () => {
    const user = await runUntilResult(sunday());
    vi.mocked(api.getAddSongsJob).mockResolvedValue(done(allAdded()));
    await user.click(within(row("I Thank God")).getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(vi.mocked(api.previewAddSongs)).toHaveBeenCalledTimes(2));
    const second = vi.mocked(api.previewAddSongs).mock.calls[1]![0];
    expect(second).toMatchObject({ playlist_id: "PL-SUNDAY", setlist_song_ids: [2000001, 2000002, 2000003], fallbacks: { [REF[0]!]: { kind: "same_title" } } });
    expect(vi.mocked(api.previewAddSongs).mock.calls[0]![0]).not.toHaveProperty("fallbacks");
    await waitFor(() => expect(vi.mocked(api.applyAddSongs)).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(within(screen.getByTestId("add-songs-result")).getByRole("heading", { level: 3 })).toHaveTextContent("Done: 1 added"));
    expect(screen.queryByTestId("add-songs-choice")).toBeNull();
    expect(within(row("I Thank God")).getByText("Same title, other number")).toBeInTheDocument();
  });

  it("a song with no default starts on the first alternative and says why there is none", async () => {
    await runUntilResult(sunday(waiting({ offer: NONE })));
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    expect(within(choice).getAllByRole("radio").map((radio) => (radio as HTMLInputElement).value)).toEqual(["retry", "pick", "skip"]);
    expect(within(choice).getByLabelText(/Try the import again/)).toBeChecked();
    expect(within(choice).getByTestId("add-songs-no-default")).toHaveTextContent("No other ProPresenter song maps every section");
  });

  it("the same-title default says so and Continue asks for it; no song without lyrics is ever offered", async () => {
    const user = await runUntilResult(sunday(waiting({ offer: SAME_TITLE })));
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    expect(within(choice).getByTestId("add-songs-way-default-hint")).toHaveTextContent("Same title, different MultiTracks number");
    expect(choice.textContent).not.toMatch(/no lyrics/i);
    await user.click(within(choice).getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(vi.mocked(api.previewAddSongs)).toHaveBeenCalledTimes(2));
    expect(vi.mocked(api.previewAddSongs).mock.calls[1]![0]).toMatchObject({ fallbacks: { [REF[0]!]: { kind: "same_title" } } });
  });

  it("Pick another ProPresenter song lists the Songs library only and Continue sends the pick", async () => {
    const user = await runUntilResult(sunday());
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    await user.click(within(choice).getByLabelText(/Pick another ProPresenter song/));
    const select = await within(choice).findByTestId("add-songs-song-select");
    expect(api.getAddSongsSongFiles).toHaveBeenCalledTimes(1);
    expect(within(select).getAllByRole("option").map((option) => option.textContent)).toEqual(["Firm Foundation", "I Thank God", "Other Song"]);
    expect(within(choice).getByRole("button", { name: "Continue" })).toBeDisabled();
    await user.selectOptions(select, "Songs / Other Song.pro");
    await user.click(within(choice).getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(vi.mocked(api.previewAddSongs)).toHaveBeenCalledTimes(2));
    expect(vi.mocked(api.previewAddSongs).mock.calls[1]![0]).toMatchObject({ fallbacks: { [REF[0]!]: { kind: "pick", file: "Songs / Other Song.pro" } } });
  });

  it("Skip this song never blocks: the row says to add it by hand and the next apply leaves it out by name", async () => {
    // Two songs wait; the first is skipped, the second is continued: the skipped one is left out of that apply.
    const user = await runUntilResult(report({
      message: "1 added, 2 need your choice.",
      songs: [waiting(), waiting({ ref_id: REF[1]!, title: TITLES[1]!, offer: SAME_TITLE }), result(REF[2]!, TITLES[2]!, "added")],
    }));
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    await user.click(within(choice).getByLabelText(/Skip this song/));
    await user.click(within(choice).getByRole("button", { name: "Continue" }));
    expect(within(row("I Thank God")).queryByTestId("add-songs-choice")).toBeNull();
    expect(within(row("I Thank God")).getByText("Skipped")).toBeInTheDocument();
    expect(within(row("I Thank God")).getByTestId("add-songs-skipped")).toHaveTextContent("Add it by hand in ProPresenter.");
    // Nothing was asked of StagePilot's backend for the skip.
    expect(vi.mocked(api.previewAddSongs)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(api.applyAddSongs)).toHaveBeenCalledTimes(1);
    await user.click(within(row("Goodness of God")).getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(vi.mocked(api.applyAddSongs)).toHaveBeenCalledTimes(2));
    expect(vi.mocked(api.applyAddSongs).mock.calls[1]![1]).toEqual([REF[0]]);
  });

  it("Try the import again runs the same songs once more with nothing else asked for", async () => {
    const user = await runUntilResult(sunday());
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    await user.click(within(choice).getByLabelText(/Try the import again/));
    await user.click(within(choice).getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(vi.mocked(api.previewAddSongs)).toHaveBeenCalledTimes(2));
    expect(vi.mocked(api.previewAddSongs).mock.calls[1]![0]).not.toHaveProperty("fallbacks");
  });

  it("a code that is not from the import says Try again, not Try the import again", async () => {
    await runUntilResult(sunday(waiting({ code: "link", offer: { ...SAME_TITLE, default: null, text: "" } })));
    const choice = within(row("I Thank God")).getByTestId("add-songs-choice");
    expect(within(choice).getByLabelText("Try again")).toBeInTheDocument();
    expect(within(choice).queryByLabelText(/Try the import again/)).toBeNull();
  });
});

describe("the warning for a song MultiTracks has not authorised", () => {
  it("is a chip and one sentence on the row of a song that was added, never an error", async () => {
    const warned = { ...result(REF[1]!, TITLES[1]!, "added"), warning: "ProPresenter says this song is not authorised by MultiTracks; it may refuse to show." };
    await runUntilResult(report({ songs: [result(REF[0]!, TITLES[0]!, "added"), warned, result(REF[2]!, TITLES[2]!, "added")] }));
    const warning = within(row("Goodness of God")).getByTestId("add-songs-warning");
    expect(warning).toHaveTextContent("Not authorised");
    expect(warning).toHaveTextContent("ProPresenter says this song is not authorised by MultiTracks; it may refuse to show.");
    expect(within(row("Goodness of God")).getByText("Added")).toBeInTheDocument();
    expect(screen.getByTestId("add-songs-result")).toHaveAttribute("data-outcome", "done");
  });
});

describe("the warning for a song that still needs one click in ProPresenter", () => {
  it("says so on the row of each song that was added, in the warning look and never as an error", async () => {
    const words = (title: string) => `ProPresenter may refuse to show ${title} until you click it once in the playlist, or restart ProPresenter.`;
    const warned = (n: number) => ({ ...result(REF[n]!, TITLES[n]!, "added"), warning: words(TITLES[n]!) });
    await runUntilResult(report({ songs: [warned(0), warned(1), result(REF[2]!, TITLES[2]!, "added")] }));
    for (const n of [0, 1]) {
      const warning = within(row(TITLES[n]!)).getByTestId("add-songs-warning");
      expect(warning).toHaveTextContent("Click it once");
      expect(warning).not.toHaveTextContent("Not authorised");
      expect(warning).toHaveTextContent(words(TITLES[n]!));
      expect(within(row(TITLES[n]!)).getByText("Added")).toBeInTheDocument();
    }
    expect(within(row(TITLES[2]!)).queryByTestId("add-songs-warning")).toBeNull();
    expect(screen.getByTestId("add-songs-result")).toHaveAttribute("data-outcome", "done");
  });
});

describe("the checks before a screen step, in the preview", () => {
  it("shows each as ready, not ready with its Do this line, or not checked; none of them stops the button", async () => {
    const stuck = addPlan([
      addSong({ ref_id: REF[0]!, title: TITLES[0]!, action: "import_then_copy", import_as: "I Thank God", offer: SAME_TITLE }),
      addSong({ ref_id: REF[1]!, title: TITLES[1]!, action: "blocked", reason: "Rental ended." }),
    ], {
      preflight: {
        ready: false,
        checks: [
          { id: "screen_unlocked", state: "not_ready", text: "The screen of the ProPresenter computer is locked.", do_this: "Unlock the ProPresenter computer's screen, then press Continue." },
          { id: "may_control", state: "ready", text: "StagePilot may control ProPresenter (Accessibility and Automation).", do_this: null },
          { id: "search_reachable", state: "unknown", text: "StagePilot cannot tell.", do_this: null },
        ],
      },
    });
    vi.mocked(api.previewAddSongs).mockResolvedValue(stuck);
    const user = userEvent.setup();
    render(<PresenterLinkSection library={libraryController("ready", { plan: plan() })} link={linkController(helperStatus("ready"))} plan={null} playing={false} />);
    await screen.findByRole("option", { name: "Sunday Morning Service" });
    await user.selectOptions(screen.getByLabelText("Playlist"), "PL-SUNDAY");
    await user.click(screen.getByRole("button", ADD));
    const pre = await screen.findByTestId("add-songs-preflight");
    const checks = within(pre).getAllByTestId("add-songs-check");
    expect(checks.map((c) => c.getAttribute("data-state"))).toEqual(["not_ready", "ready", "unknown"]);
    expect(within(checks[0]!).getByText("Screen unlocked")).toBeInTheDocument();
    expect(within(checks[0]!).getByText("Not ready")).toBeInTheDocument();
    expect(within(checks[0]!).getByTestId("add-songs-check-do")).toHaveTextContent("Do this: Unlock the ProPresenter computer's screen");
    expect(within(checks[1]!).getByText("Ready")).toBeInTheDocument();
    expect(within(checks[2]!).getByText("Not checked")).toBeInTheDocument();
    expect(within(pre).getByTestId("add-songs-preflight-goes-on")).toHaveTextContent("Songs that need the screen go to their default");
  });
});
