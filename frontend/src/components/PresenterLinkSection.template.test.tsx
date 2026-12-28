import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as api from "../api";
import { libraryController, libraryPlan, librarySong, librarySongOf } from "../test/libraryFixtures";
import { followController } from "../test/presenterFollowFixtures";
import { addPlan, addSong, helperStatus, jobOf, linkController, playlists, report, result } from "../test/propresenterLinkFixtures";
import { PresenterLinkSection } from "./PresenterLinkSection";
import { PRESENTER_LINK_OPEN_KEY } from "./proPresenterLinkState";

/**
 * BUILD-21C: the import can set a song's Lyrics Bus template in Playback. The one switch that allows it is off at first and says what it
 * does; the preview says, before anything happens, what StagePilot will (or could) do; the result says what came of it, song by song.
 */
vi.mock("../api", async (original) => ({
  ...(await original<typeof import("../api")>()),
  getProPresenterPlaylists: vi.fn(),
  lookupAddSongsTitles: vi.fn(),
  previewAddSongs: vi.fn(),
  applyAddSongs: vi.fn(),
  getAddSongsJob: vi.fn(),
}));

const NOW = Date.parse("2026-11-19T08:00:00Z");
const NO_CUES = { works: false, code: "no_cues", text: "Not available: Playback has no lyric cues for this song", advice: "In Playback open the song, Lyrics Bus, and choose a ProPresenter 1 Line Template." } as const;
const WILL = "StagePilot will set the Lyrics Bus in Playback to ProPresenter 1 Line Template for this song (Playback must be idle).";
const COULD = "StagePilot could set the Lyrics Bus in Playback to ProPresenter 1 Line Template for this song during the import. Choose the number under Lyric lines per slide, or do it by hand in Playback (the song, Lyrics Bus, ProPresenter 1 Line Template); Playback must be idle.";
const fixable = (fix_words: string) => ({ ...NO_CUES, fix: "set_template", template: "ProPresenter 1 Line Template", fix_words });

const songs = () => libraryPlan([
  librarySongOf("Holy Forever", 1, { library: librarySong({ title: "Holy Forever", position: 1, setlist_song_id: 30389715, content_id: 43302, key: "G" }) }),
  librarySongOf("Battle Belongs", 2, { library: librarySong({ title: "Battle Belongs", position: 2, setlist_song_id: 30389716, content_id: 23126, key: "Ab" }) }),
]);
const draw = (follow = followController()) => render(
  <PresenterLinkSection follow={follow} library={libraryController("ready", { plan: songs() })} link={linkController(helperStatus("ready"))} plan={null} />,
);
const ready = async () => { await screen.findByRole("option", { name: "Sunday Morning Service" }); return userEvent.setup({ advanceTimers: vi.advanceTimersByTime }); };

beforeEach(() => {
  window.localStorage.setItem(PRESENTER_LINK_OPEN_KEY, "true");
  vi.useFakeTimers({ shouldAdvanceTime: true, now: NOW });
  vi.mocked(api.getProPresenterPlaylists).mockResolvedValue({ playlists: playlists() });
  vi.mocked(api.lookupAddSongsTitles).mockImplementation(async (titles) => ({ titles: titles.map((title) => ({ title, state: "found" as const })) }));
  vi.mocked(api.applyAddSongs).mockResolvedValue({ job_id: "fedcba9876543210fedcba9876543210", plan_id: "p", state: "running" });
  vi.mocked(api.getAddSongsJob).mockResolvedValue(jobOf());
});
afterEach(() => { vi.clearAllMocks(); vi.useRealTimers(); window.localStorage.clear(); });

describe("Lyric lines per slide", () => {
  it("starts Off and saves a choice of 1, 2 or 4", async () => {
    const follow = followController();
    draw(follow);
    const user = await ready();
    const box = screen.getByLabelText("Lyric lines per slide");
    expect(box).toHaveValue("0");
    expect(within(box).getAllByRole("option").map((o) => o.textContent)).toEqual(["Off", "1 line", "2 lines", "4 lines"]);
    expect(screen.getByRole("button", { name: "Check now" })).toBeDisabled();
    await user.selectOptions(box, "1");
    expect(follow.setLyricLines).toHaveBeenCalledWith(1);
  });

  it("shows the saved choice and why a song was left alone, and can check now", async () => {
    const seed = followController({ lyricLines: 1 });
    const follow = { ...seed, status: { ...seed.status!, lyric_lines: { lines: 1 as const, legacy_import_only: false, running: false, message: "Checked Playback", songs: [{ id: 1, title: "Test Song", state: "own_cues" as const, text: "Has its own User Cues. Left alone." }] } } };
    draw(follow);
    const user = await ready();
    expect(screen.getByLabelText("Lyric lines per slide")).toHaveValue("1");
    expect(screen.getByTestId("lyric-lines-status")).toHaveTextContent("Test Song: Has its own User Cues. Left alone.");
    await user.click(screen.getByRole("button", { name: "Check now" }));
    expect(follow.checkLyrics).toHaveBeenCalledOnce();
  });

  it("lets a legacy import-only user expressly choose Off", async () => {
    const follow = followController({ legacyImportOnly: true });
    draw(follow);
    const user = await ready();
    const box = screen.getByLabelText("Lyric lines per slide");
    expect(box).toHaveValue("legacy");
    await user.selectOptions(box, "0");
    expect(follow.setLyricLines).toHaveBeenCalledWith(0);
  });

  it("is not drawn when the settings cannot be saved from here", async () => {
    render(<PresenterLinkSection library={libraryController("ready", { plan: songs() })} link={linkController(helperStatus("ready"))} plan={null} />);
    await ready();
    expect(screen.queryByLabelText("Lyric lines per slide")).toBeNull();
  });
});

// The button makes the preview and, when nothing is stuck, applies it in the same press (as before): the preview is on screen when a song
// is stuck, so the plan here has one that is not in ProPresenter.
const STUCK = () => addSong({ ref_id: "30389716", title: "Battle Belongs", action: "blocked", reason: "Not in ProPresenter." });

describe("the preview says it before it happens", () => {
  const preview = async (words: string) => {
    vi.mocked(api.previewAddSongs).mockResolvedValue(addPlan([addSong({ ref_id: "30389715", title: "Holy Forever", auto_presenter: fixable(words) }), STUCK()]));
    draw();
    const user = await ready();
    await user.selectOptions(screen.getByLabelText("Playlist"), "PL-SUNDAY");
    await user.click(screen.getByRole("button", { name: "Import songs to ProPresenter" }));
    return screen.findByTestId("add-songs-preview");
  };

  it("with the setting on: the one sentence of what will be done, under Auto-Presenter's own words", async () => {
    const shown = await preview(WILL);
    expect(within(shown).getByTestId("add-songs-template-fix")).toHaveTextContent(WILL);
    expect(within(shown).getAllByTestId("add-songs-auto-presenter")[0]).toHaveTextContent(/not available/i);
  });

  it("with the setting off: what could be done and how", async () => {
    const shown = await preview(COULD);
    expect(within(shown).getByTestId("add-songs-template-fix")).toHaveTextContent("could set the Lyrics Bus");
  });

  it("says nothing of it for a song that has no fix", async () => {
    vi.mocked(api.previewAddSongs).mockResolvedValue(addPlan([addSong({ ref_id: "30389715", title: "Holy Forever", auto_presenter: NO_CUES }), STUCK()]));
    draw();
    const user = await ready();
    await user.selectOptions(screen.getByLabelText("Playlist"), "PL-SUNDAY");
    await user.click(screen.getByRole("button", { name: "Import songs to ProPresenter" }));
    const shown = await screen.findByTestId("add-songs-preview");
    expect(within(shown).queryByTestId("add-songs-template-fix")).toBeNull();
  });
});

describe("the result says what came of it, song by song", () => {
  const finish = async (template: { state: string; template: string; cues: number | null; why: string | null; text: string }) => {
    vi.mocked(api.previewAddSongs).mockResolvedValue(addPlan([addSong({ ref_id: "30389715", title: "Holy Forever", auto_presenter: fixable(WILL) })]));
    vi.mocked(api.getAddSongsJob).mockResolvedValue(jobOf({ state: "done", report: report({ songs: [{ ...result("30389715", "Holy Forever", "added"), template }] }) }));
    draw();
    const user = await ready();
    await user.selectOptions(screen.getByLabelText("Playlist"), "PL-SUNDAY");
    await user.click(screen.getByRole("button", { name: "Import songs to ProPresenter" }));
    await vi.advanceTimersByTimeAsync(5);
    return screen.findByTestId("add-songs-result");
  };

  it("a template that was set: the cue count", async () => {
    const shown = await finish({ state: "template_set", template: "ProPresenter 1 Line Template", cues: 55, why: null, text: "StagePilot set the Lyrics Bus in Playback to ProPresenter 1 Line Template: the song has 55 lyric cues now." });
    const line = within(shown).getByTestId("add-songs-template-result");
    expect(line).toHaveTextContent("Lyrics Bus set.");
    expect(line).toHaveTextContent("55 lyric cues");
  });

  it.each([
    ["template_not_offered", "No template offered", "Playback offers no ProPresenter template"],
    ["template_refused", "Playback left alone", "StagePilot did not change Playback: Playback is playing."],
    ["template_failed", "Not set", "Setting the Lyrics Bus in Playback did not finish: it took too long."],
  ])("%s", async (state, label, text) => {
    const shown = await finish({ state, template: "ProPresenter 1 Line Template", cues: null, why: null, text });
    const line = within(shown).getByTestId("add-songs-template-result");
    expect(line).toHaveTextContent(`${label}.`);
    expect(line).toHaveTextContent(text);
  });
});
