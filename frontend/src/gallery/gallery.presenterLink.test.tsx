import { render, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { Frame } from "./Gallery";
import { installMadeUpApi } from "./madeUpApi";

/** The Presenter Link states of the section gallery: each one is reached by pressing the real buttons (made-up answers, no backend). */
const real = window.fetch;
beforeEach(() => { installMadeUpApi(); window.localStorage.clear(); });
afterEach(() => { window.fetch = real; });
// The gallery presses every sample's real buttons one after another; the slow macOS Intel runner needs well over 15 s for the later ones (release dry runs, three times, a different test each time; the file now draws 22 states, one after another, and took about 230 s there).
// 2.46.1 stable build: the whole file took 172-190 s on the Intel runner three times in a row (150 s was not enough); 420 s.
const WAIT = { timeout: 420000 };
const sample = (id: string) => document.querySelector(`[data-sample="presenter-link-${id}"]`) as HTMLElement;
const hook = (id: string, testId: string) => () => { const found = sample(id)?.querySelector(`[data-testid="${testId}"]`); expect(found, `${id}: ${testId}`).not.toBeNull(); return found as HTMLElement; };
const draw = () => render(<Frame only={["presenter-link"]} />);

describe("the Presenter Link states", { timeout: 450000 }, () => {
  it("lists every state, as the task names them", () => {
    draw();
    const ids = Array.from(document.querySelectorAll('[data-group="presenter-link"] [data-sample]')).map((node) => node.getAttribute("data-sample")?.replace("presenter-link-", ""));
    expect(ids).toEqual(["lyric-lines-off", "lyric-lines-check", "closed-ready", "closed-some", "closed-none", "closed-playing", "closed-no-songs", "open", "forced-preview", "forced-importing", "forced-finished", "no-playlists", "options", "end-of-playlist", "last-section", "no-sections", "two-headers", "names", "playback", "mixed", "no-songs", "playback-stopped", "pick-one", "picked", "picked-by-name", "statuses", "not-a-song", "playing", "swap", "previewing", "progress", "result", "result-differs", "result-stopped", "result-names", "choice", "choice-no-default", "choice-pick", "choice-skipped", "choice-continued", "choice-reasons", "preflight", "preflight-ready", "not-authorised", "live", "library", "try-again", "this-computer", "not-ready"]);
  });

  it("the fold: every closed state is folded and says whether the songs can be imported; the others are open for what they show", async () => {
    draw();
    const toggleOf = (id: string) => within(sample(id)).getByRole("button", { name: /^Presenter Link/ });
    const summaryOf = (id: string) => within(sample(id)).getByTestId("presenter-link-summary");
    await waitFor(() => expect(summaryOf("closed-some")).toHaveTextContent("3 of 4 songs can be imported"), WAIT);
    for (const [id, words] of [["closed-ready", "4 songs ready to import"], ["closed-none", "No songs can be imported"], ["closed-playing", "Not while a song plays"], ["closed-no-songs", "No songs in the plan"]] as const) {
      await waitFor(() => expect(summaryOf(id)).toHaveTextContent(words), WAIT);
    }
    for (const id of ["closed-ready", "closed-some", "closed-none", "closed-playing", "closed-no-songs"]) {
      expect(toggleOf(id), id).toHaveAttribute("aria-expanded", "false");
      expect(sample(id).querySelector("[data-part=region]"), id).toHaveAttribute("data-state", "closed");
    }
    // The states that show the body start from the remembered open flag.
    for (const id of ["no-playlists", "options", "playback", "result"]) expect(toggleOf(id), id).toHaveAttribute("aria-expanded", "true");
  });

  it("opened with the heading: the body is open and the header line stays", async () => {
    draw();
    await waitFor(() => expect(within(sample("open")).getByRole("button", { name: /^Presenter Link/ })).toHaveAttribute("aria-expanded", "true"), WAIT);
    expect(within(sample("open")).getByTestId("presenter-link-summary")).toHaveTextContent("4 songs ready to import");
    await waitFor(() => expect(within(sample("open")).getByLabelText("Section")).toHaveValue("Worship"), WAIT);
  });

  it("folded, then the work arrives: the section opens by itself and the header says what it is doing", async () => {
    draw();
    await waitFor(() => expect(within(sample("forced-preview")).getByTestId("add-songs-preview")).toBeInTheDocument(), WAIT);
    expect(within(sample("forced-preview")).getByRole("button", { name: /^Presenter Link/ })).toHaveAttribute("aria-expanded", "true");
    expect(within(sample("forced-preview")).getByTestId("presenter-link-summary")).toHaveTextContent("1 can't be imported yet");
    await waitFor(() => expect(within(sample("forced-importing")).getByTestId("add-songs-progress")).toBeInTheDocument(), WAIT);
    expect(within(sample("forced-importing")).getByRole("button", { name: /^Presenter Link/ })).toHaveAttribute("aria-expanded", "true");
    expect(within(sample("forced-importing")).getByTestId("presenter-link-summary")).toHaveTextContent("Importing\u2026");
    await waitFor(() => expect(within(sample("forced-finished")).getByTestId("add-songs-result")).toBeInTheDocument(), WAIT);
    expect(within(sample("forced-finished")).getByRole("button", { name: /^Presenter Link/ })).toHaveAttribute("aria-expanded", "true");
    expect(within(sample("forced-finished")).getByTestId("presenter-link-summary")).toHaveTextContent("Done: 4 added");
  });

  it("no playlists yet: nothing to choose, the button off with its reason", async () => {
    draw();
    await waitFor(() => expect(within(sample("no-playlists")).getByTestId("add-songs-reason")).toHaveTextContent("Choose a playlist"), WAIT);
    expect(within(sample("no-playlists")).getByRole("button", { name: "Import songs to ProPresenter" })).toBeDisabled();
    expect(within(sample("no-playlists")).getByLabelText("Playlist").querySelectorAll("option")).toHaveLength(1);
  });

  it("options chosen: the playlist and the section are picked and the button is on", async () => {
    draw();
    await waitFor(() => expect(within(sample("options")).getByLabelText("Section")).toHaveValue("Worship"), WAIT);
    expect(within(sample("options")).getByRole("button", { name: "Import songs to ProPresenter" })).toBeEnabled();
    expect(Array.from(within(sample("options")).getByLabelText("Section").querySelectorAll("option")).map((o) => o.textContent)).toEqual(["Welcome", "Worship", "Message", "Closing"]);
  });

  it("the Section box: the section with a usual song name first, else the last one (End of Playlist only with no section), and two headers of one name show the engine's line and stop the button", async () => {
    draw();
    await waitFor(() => expect(within(sample("end-of-playlist")).getByLabelText("Playlist")).toHaveValue("PL-SUNDAY"), WAIT);
    expect(within(sample("end-of-playlist")).getByLabelText("Section")).toHaveValue("Worship");
    await waitFor(() => expect(within(sample("last-section")).getByLabelText("Playlist")).toHaveValue("PL-TWO"), WAIT);
    expect(within(sample("last-section")).getByLabelText("Section")).toHaveValue("Closing");
    await waitFor(() => expect(within(sample("no-sections")).getByLabelText("Playlist")).toHaveValue("PL-WED"), WAIT);
    expect(Array.from(within(sample("no-sections")).getByLabelText("Section").querySelectorAll("option")).map((o) => o.textContent)).toEqual(["End of Playlist"]);
    await waitFor(() => expect(hook("two-headers", "add-songs-two-headers")()).toHaveTextContent("More than one header in this playlist is named \u201CWorship\u201D."), WAIT);
    expect(within(sample("two-headers")).getByRole("button", { name: "Import songs to ProPresenter" })).toBeDisabled();
  });

  it("Planning Center names only: cards with a Planning Center chip; one is Not in ProPresenter and cannot be selected", async () => {
    draw();
    await waitFor(() => expect(sample("names").querySelector('[data-blocked="missing"]')).not.toBeNull(), WAIT);
    const blocked = sample("names").querySelector('[data-blocked="missing"]') as HTMLElement;
    expect(blocked).toHaveTextContent("Firm Foundation");
    expect(blocked).toHaveTextContent("Not in ProPresenter");
    expect(within(blocked).getByRole("checkbox")).toBeDisabled();
    expect(sample("names").querySelector('[data-testid="add-songs-songs"]')).toHaveAttribute("data-source", "planning-center");
    expect(within(sample("names")).getAllByTestId("add-songs-source-chip")).toHaveLength(4);
  });

  it("Playback data: four songs with key, mtID and the order written on the card, never Playback's own song number", async () => {
    draw();
    await waitFor(() => expect(within(sample("playback")).getAllByTestId("add-songs-order")).toHaveLength(4), WAIT);
    const rows = within(sample("playback")).getAllByTestId("add-songs-row");
    expect(rows).toHaveLength(4);
    expect(rows.map((row) => within(row).getByTestId("add-songs-mtid").textContent)).toEqual(["43302", "23126", "31877", "8412"]);
    expect(rows[0]).toHaveTextContent("G (was F) mtID-43302");
    expect(rows[0]).toHaveTextContent("Count Off \u00B7 Intro \u00B7 Verse 1 \u00B7 Chorus");
    expect(rows[0]).not.toHaveTextContent("Radio");
    expect(rows[0]?.textContent).not.toMatch(/3038971\d/);
    expect(within(rows[0]!).queryByRole("button", { name: /Sections/ })).toBeNull();
    expect(within(rows[0]!).getByTestId("library-bar")).toBeInTheDocument();
  });

  it("the reason beside the button is a pill: no playlist chosen, and no song ticked", async () => {
    draw();
    await waitFor(() => expect(within(sample("no-playlists")).getByTestId("add-songs-reason")).toHaveAttribute("data-reason-pill", "true"), WAIT);
    await waitFor(() => expect(within(sample("no-songs")).getByTestId("add-songs-reason")).toHaveTextContent("Select a song"), WAIT);
    const pill = within(sample("no-songs")).getByTestId("add-songs-reason");
    expect(pill).toHaveAttribute("data-reason-pill", "true");
    expect(within(sample("no-songs")).getByRole("button", { name: "Import songs to ProPresenter" })).toBeDisabled();
    expect(pill.closest("[data-part=buttons]")).toContainElement(within(sample("no-songs")).getByRole("button", { name: "Import songs to ProPresenter" }));
  }, 30000);

  it("mixed selection: two cards off, the count says so", async () => {
    draw();
    await waitFor(() => expect(hook("mixed", "add-songs-count")()).toHaveTextContent("2 of 4 selected"), WAIT);
    expect(within(sample("mixed")).getByRole("checkbox", { name: "Battle Belongs" })).not.toBeChecked();
    expect(within(sample("mixed")).getByRole("checkbox", { name: "Holy Forever" })).toBeChecked();
  });

  it("one press stops at a preview with a blocked song: the reason, the guess line and Skip", async () => {
    draw();
    await waitFor(() => expect(within(sample("playback-stopped")).getByRole("button", { name: "Skip those and import the rest" })).toBeEnabled(), WAIT);
    expect(hook("playback-stopped", "add-songs-reason")()).toHaveTextContent("1 can't be imported yet");
    expect(hook("playback-stopped", "add-songs-stuck")()).toHaveTextContent("Can't map");
    expect(hook("playback-stopped", "add-songs-guessed")()).toHaveTextContent("Check");
    expect(hook("playback-stopped", "add-songs-summary")()).toHaveTextContent("3 to add \u00B7 1 can't map");
    const phrases = within(sample("playback-stopped")).getAllByTestId("add-songs-phrase").map((node) => node.textContent);
    expect(phrases).toContain("Interlude (3rd use): 2nd group");
    expect(phrases).toContain("Missing: Bridge");
    const preview = within(sample("playback-stopped")).getAllByTestId("add-songs-preview-song");
    expect(within(preview[0]!).getByTestId("add-songs-auto-presenter")).toHaveTextContent("Auto-Presenter: will follow this song");
    expect(within(preview[1]!).getByTestId("add-songs-auto-presenter")).toHaveTextContent("Auto-Presenter: not available. Playback has no lyric cues for this song. In Playback open the song, Lyrics Bus, and choose a ProPresenter 1 Line Template.");
  });

  it("Pick one: the card has the files as radio buttons under the title and nothing was imported", async () => {
    draw();
    await waitFor(() => expect(within(sample("pick-one")).getByRole("radiogroup", { name: "Firm Foundation: use file" })).toBeInTheDocument(), WAIT);
    const radios = within(sample("pick-one")).getAllByRole("radio");
    expect(radios.map((radio) => radio.textContent)).toEqual(["Firm Foundation (Live)", "Firm Foundation"]);
    expect(within(sample("pick-one")).getByTestId("add-songs-summary")).toHaveTextContent("1 pick one");
    expect(within(sample("pick-one")).getByRole("checkbox", { name: "Firm Foundation" }).closest("li")).toContainElement(radios[0]!);
    expect(within(sample("pick-one")).queryByRole("dialog")).toBeNull();
  });

  it("Pick one, picked: the card is New copy with its quiet phrase and Change, and the buttons are gone", async () => {
    draw();
    await waitFor(() => expect(within(sample("picked")).getByTestId("add-songs-using")).toHaveTextContent("Using \u201CFirm Foundation (Live)\u201D"), WAIT);
    const li = within(sample("picked")).getByRole("checkbox", { name: "Firm Foundation" }).closest("li") as HTMLElement;
    expect(within(li).getByTestId("add-songs-using-chip")).toHaveTextContent("New copy");
    expect(within(li).getByRole("button", { name: "Firm Foundation: change the file" })).toHaveTextContent("Change");
    expect(within(li).queryByRole("radiogroup")).toBeNull();
    expect(window.localStorage.getItem("stagepilot.presenter-song-file.8412")).toBe("Songs / Firm Foundation (Live).pro");
  });

  it("Pick one, decided by the name rule: the same phrase and Change, and Change brings the buttons back with the file checked", async () => {
    draw();
    await waitFor(() => expect(within(sample("picked-by-name")).getByTestId("add-songs-using")).toHaveTextContent("Using \u201CFirm Foundation\u201D"), WAIT);
    const li = within(sample("picked-by-name")).getByRole("checkbox", { name: "Firm Foundation" }).closest("li") as HTMLElement;
    expect(within(li).getByTestId("add-songs-using-chip").getAttribute("title")).toContain("its name matches the Playback title");
    within(li).getByRole("button", { name: "Firm Foundation: change the file" }).click();
    await waitFor(() => expect(within(li).getAllByRole("radio").map((radio) => radio.getAttribute("aria-checked"))).toEqual(["false", "true"]), WAIT);
  });

  it("a Playback item that is not a song is a plain row: Other item, nothing to import, no pick and no failure", async () => {
    draw();
    await waitFor(() => expect(hook("not-a-song", "add-songs-summary")()).toBeInTheDocument(), WAIT);
    // 2 go in, 1 cannot be mapped (Firm Foundation); the soundbed is counted as none of these.
    expect(hook("not-a-song", "add-songs-summary")()).toHaveTextContent("2 to add \u00B7 1 can't map");
    const row = within(sample("not-a-song")).getByText("Soft Piano Soundbed").closest("li")!;
    expect(row).toHaveTextContent("Other item");
    expect(row).toHaveTextContent("Playback item: nothing to import");
    expect(within(row as HTMLElement).queryByRole("radio")).toBeNull();
  });

  it("every status in one preview: the four of the old screenshot, then will import, can't map, no mtID, check, ready and new copy", async () => {
    draw();
    await waitFor(() => expect(hook("statuses", "add-songs-preview")()).toBeInTheDocument(), WAIT);
    const rows = within(sample("statuses")).getAllByTestId("add-songs-preview-song");
    expect(rows.map((row) => [row.querySelector("h3, span")?.textContent, within(row).getByTestId("add-songs-status").textContent?.replace(/^[^A-Za-z]+/, "")])).toEqual([
      ["Holy Forever", "In playlist"], ["Battle Belongs", "Can't import"], ["Gratitude", "In playlist"], ["Firm Foundation", "Pick one"],
      ["Living Hope", "Will import"], ["Graves Into Gardens", "Can't map"], ["Goodness of God", "No mtID"], ["What a Beautiful Name", "Check"],
      ["Great Are You Lord", "Ready"], ["Build My Life", "New copy"],
    ]);
    expect(rows.map((row) => row.querySelector("[data-testid=add-songs-phrase]")?.textContent ?? null)).toEqual([
      null, "Needs a Mac", null, null, null, "Missing: Bridge 2", null, "Interlude (3rd use): 2nd group", "Copy exists", "Playback order, \u201C(2)\u201D",
    ]);
    expect(within(rows[3]!).getAllByRole("listitem").map((file) => file.textContent)).toEqual(["Songs / Firm Foundation (Live).pro", "Songs / Firm Foundation.pro"]);
    expect(within(sample("statuses")).getByTestId("add-songs-summary")).toHaveTextContent("4 to add \u00B7 2 in playlist \u00B7 1 can't import \u00B7 1 can't map \u00B7 1 no mtID \u00B7 1 pick one");
    expect(within(sample("statuses")).getByTestId("add-songs-playlist-line")).toHaveTextContent("Sunday Morning Service \u203A Worship");
    expect(within(sample("statuses")).queryByTestId("add-songs-version")).toBeNull();
    // The cards are all ten songs, and the one with no number says so.
    expect(within(sample("statuses")).getAllByTestId("add-songs-row")).toHaveLength(10);
    expect(within(sample("statuses")).getByRole("checkbox", { name: "Goodness of God" }).closest("li")).toHaveTextContent("Bb mtID\u2014");
  });

  it("a song is playing: one short line at the top", async () => {
    draw();
    await waitFor(() => expect(hook("playing", "add-songs-playing")()).toHaveTextContent(/^Song playing: wait$/), WAIT);
  });

  it("the swap keeps the person's tick: Battle Belongs stays off when Playback gives the songs, and again when it loses them", async () => {
    draw();
    const box = (name: string) => ({ checked: within(sample("swap")).getByRole("checkbox", { name }).getAttribute("aria-checked") === "true" });
    await waitFor(() => expect(sample("swap").querySelector('[data-testid="add-songs-songs"]')).toHaveAttribute("data-source", "playback"), WAIT);
    expect(box("Battle Belongs").checked).toBe(false);
    expect(box("Holy Forever").checked).toBe(true);
    expect(within(sample("swap")).getAllByTestId("add-songs-mtid")).toHaveLength(4);
    within(sample("swap")).getByRole("button", { name: "Playback loses the songs" }).click();
    await waitFor(() => expect(sample("swap").querySelector('[data-testid="add-songs-songs"]')).toHaveAttribute("data-source", "planning-center"), WAIT);
    expect(box("Battle Belongs").checked).toBe(false);
  });

  it("previewing, progress, result, the refusal and the library instruction are each reached by pressing the button", async () => {
    draw();
    await waitFor(() => expect(within(sample("previewing")).getByRole("button", { name: /^Importing/ })).toBeDisabled(), WAIT);
    await waitFor(() => expect(within(sample("progress")).getByTestId("add-songs-progress")).toBeInTheDocument(), WAIT);
    await waitFor(() => expect(within(sample("result")).getByTestId("add-songs-result")).toHaveAttribute("data-outcome", "done"), WAIT);
    expect(within(sample("result")).getByTestId("add-songs-result").querySelector("h3")).toHaveTextContent("Done: 4 added");
    expect(within(sample("result")).getByTestId("add-songs-guess-note")).toHaveTextContent("Check");
    expect(within(sample("result")).getByTestId("add-songs-guess-note")).toHaveTextContent("Interlude (3rd use): 2nd group");
    await waitFor(() => expect(within(sample("result-differs")).getByTestId("add-songs-result").querySelector("h3")).toHaveTextContent("3 added, 1 differs"), WAIT);
    expect(within(sample("result-differs")).getByTestId("add-songs-differences")).toHaveTextContent("Item 7: duration 80 \u2192 0");
    await waitFor(() => expect(within(sample("result-stopped")).getByTestId("add-songs-result").querySelector("h3")).toHaveTextContent("Stopped: Can't import \u201CBattle Belongs\u201D"), WAIT);
    await waitFor(() => expect(within(sample("result-names")).getByTestId("add-songs-result")).toHaveAttribute("data-outcome", "done"), WAIT);
    await waitFor(() => expect(within(sample("live")).getByTestId("add-songs-result")).toHaveAttribute("data-outcome", "live_on_screen"), WAIT);
    expect(within(sample("live")).getByTestId("add-songs-result").querySelector("h3")).toHaveTextContent("Live on screen: clear it, then try again");
    expect(within(sample("live")).getByRole("button", { name: "Try again" })).toBeInTheDocument();
    await waitFor(() => expect(within(sample("library")).getByTestId("add-songs-open-library")).toBeInTheDocument(), WAIT);
  });

  it("Try again makes a new preview and the second job runs", async () => {
    draw();
    // The first job was refused (live on screen); the second is running: its newest step is on screen and the first result is gone.
    await waitFor(() => expect(within(sample("try-again")).getByTestId("add-songs-now")).toHaveTextContent("Making the copy"), WAIT);
    expect(within(sample("try-again")).queryByTestId("add-songs-result")).toBeNull();
    expect(within(sample("try-again")).queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("on this computer the section is the same, and with the Link not ready it is drawn locked", async () => {
    draw();
    await waitFor(() => expect(within(sample("this-computer")).getByLabelText("Section")).toHaveValue("Worship"), WAIT);
    const locked = sample("not-ready").querySelector('[data-testid="presenter-link-section"]');
    expect(locked).not.toBeNull();
    expect(locked?.querySelector("fieldset")).toBeDisabled();
    expect(within(sample("not-ready")).getByRole("button", { name: "Import songs to ProPresenter" })).toBeDisabled();
  });

  it("a song that needs a choice: the real reason, one Do this line, the default first, and Continue; nothing says Stopped", async () => {
    draw();
    await waitFor(() => expect(within(sample("choice")).getByTestId("add-songs-choice")).toBeInTheDocument(), WAIT);
    const result = within(sample("choice")).getByTestId("add-songs-result");
    expect(within(result).getByRole("heading", { level: 3 })).toHaveTextContent("2 added, 1 needs your choice");
    expect(within(sample("choice")).getByTestId("presenter-link-summary")).toHaveTextContent("2 added, 1 needs your choice");
    const choice = within(result).getByTestId("add-songs-choice");
    expect(within(choice).getByTestId("add-songs-reason-text")).toHaveTextContent("found no single song for MultiTracks number 28708");
    expect(within(choice).getByTestId("add-songs-do-this")).toHaveTextContent("Do this:");
    expect(within(choice).getAllByRole("radio").map((r) => (r as HTMLInputElement).value)).toEqual(["default", "retry", "pick", "skip"]);
    expect(within(choice).getByTestId("add-songs-way-default-hint")).toHaveTextContent("Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names.");
    expect(result.textContent).not.toMatch(/Stopped|Can't import/);
    await waitFor(() => expect(within(sample("choice-no-default")).getByTestId("add-songs-no-default")).toHaveTextContent("No other ProPresenter song maps every section"), WAIT);
  });

  it("pick another opens the chooser of the Songs library; skip says add it by hand; continue runs a second apply", async () => {
    draw();
    await waitFor(() => expect(within(sample("choice-pick")).getByTestId("add-songs-song-select")).toBeInTheDocument(), WAIT);
    expect(within(within(sample("choice-pick")).getByTestId("add-songs-song-select")).getAllByRole("option").map((o) => o.textContent)).toEqual(["Firm Foundation", "Goodness of God", "I Thank God", "Living Hope"]);
    expect(within(sample("choice-pick")).getByRole("button", { name: "Continue" })).toBeDisabled();
    await waitFor(() => expect(within(sample("choice-skipped")).getByTestId("add-songs-skipped")).toHaveTextContent("Add it by hand in ProPresenter."), WAIT);
    await waitFor(() => expect(within(sample("choice-continued")).getByTestId("add-songs-result")).toHaveTextContent("Done: 1 added"), WAIT);
    expect(within(sample("choice-continued")).getByText("Same title, other number")).toBeInTheDocument();
    expect(within(sample("choice-continued")).queryByTestId("add-songs-choice")).toBeNull();
  });

  it("the real reasons, the checks before the screen, and the warning for a song MultiTracks has not authorised", async () => {
    draw();
    await waitFor(() => expect(within(sample("choice-reasons")).getAllByTestId("add-songs-choice")).toHaveLength(3), WAIT);
    const reasons = within(sample("choice-reasons")).getAllByTestId("add-songs-reason-text").map((n) => n.textContent);
    expect(reasons[0]).toContain("screen of the ProPresenter computer is locked");
    expect(reasons[1]).toContain("not allowed to control ProPresenter");
    expect(reasons[2]).toContain("MultiTracks login");
    expect(within(sample("choice-reasons")).getAllByTestId("add-songs-do-this")).toHaveLength(3);
    await waitFor(() => expect(within(sample("preflight")).getAllByTestId("add-songs-check").map((c) => c.getAttribute("data-state"))).toEqual(["not_ready", "ready", "unknown"]), WAIT);
    expect(within(sample("preflight")).getByTestId("add-songs-check-do")).toHaveTextContent("Unlock the ProPresenter computer's screen");
    await waitFor(() => expect(within(sample("preflight-ready")).getAllByTestId("add-songs-check").map((c) => c.getAttribute("data-state"))).toEqual(["ready", "ready", "ready"]), WAIT);
    expect(within(sample("preflight-ready")).queryByTestId("add-songs-preflight-goes-on")).toBeNull();
    await waitFor(() => expect(within(sample("not-authorised")).getByTestId("add-songs-warning")).toHaveTextContent("not authorised by MultiTracks"), WAIT);
    expect(within(sample("not-authorised")).getByTestId("add-songs-result")).toHaveAttribute("data-outcome", "done");
  });
});
