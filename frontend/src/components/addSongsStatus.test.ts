import { describe, expect, it } from "vitest";

import { addPlan, addSong, guess, report, result } from "../test/propresenterLinkFixtures";
import type { AddSongsSong } from "../propresenterLink";
import { differenceLine, finishedWords, guessesPhrase, guessPhrase, isToAdd, placeHeading, resultHeading, resultWord, songDetail, songStatus, STATUS, stoppedAt, summaryLine, warningChip, type StatusKey } from "./addSongsStatus";

const song = (over: Partial<AddSongsSong> = {}) => addSong({ ref_id: "1", title: "Holy Forever", ...over });
const MISSING = [{ section: "Bridge 2", group: null, how: "missing", line: "No group called Bridge 2." }, { section: "Bridge 2", group: null, how: "missing", line: null }];

/** Every status the preview can show, with the song the engine would send for it. */
const CASES: { name: string; song: AddSongsSong; key: StatusKey; chip: string; phrase: string | null }[] = [
  { name: "a Playback item that is not a song", song: song({ action: "not_a_song", file: null, content_id: 70, content_type_id: 33, reason: "Playback item, not a song: nothing to import." }), key: "not_a_song", chip: "Other item", phrase: "Playback item: nothing to import" },
  { name: "already in the playlist", song: song({ action: "reuse", file: "Holy Forever (1)", already_in_playlist: true }), key: "in_playlist", chip: "In playlist", phrase: null },
  { name: "a copy exists and will be added", song: song({ action: "reuse", file: "Holy Forever (1)" }), key: "ready", chip: "Ready", phrase: "Copy exists" },
  { name: "a title-only song goes in as it is", song: song({ action: "as_is", file: "Holy Forever" }), key: "ready", chip: "Ready", phrase: "Used as is" },
  { name: "a new copy, named by its suffix", song: song({ action: "copy", file: "Holy Forever (2)" }), key: "new_copy", chip: "New copy", phrase: "Playback order, \u201C(2)\u201D" },
  { name: "a new copy whose name does not start with the title", song: song({ action: "copy", file: "Other (1)" }), key: "new_copy", chip: "New copy", phrase: "Playback order, \u201COther (1)\u201D" },
  { name: "not in ProPresenter, importable", song: song({ action: "import_then_copy", file: "Holy Forever (1)", import_as: "Holy Forever" }), key: "will_import", chip: "Will import", phrase: null },
  { name: "not in ProPresenter, no Mac", song: song({ action: "blocked", file: null, reason: "ProPresenter does not have this song and it cannot be imported from here. Importing a song needs a Mac; this computer is not one." }), key: "cant_import", chip: "Can't import", phrase: "Needs a Mac" },
  { name: "not in ProPresenter, cannot import for another reason", song: song({ action: "blocked", file: null, reason: "ProPresenter does not have this song and it cannot be imported from here. Allow screen control first." }), key: "cant_import", chip: "Can't import", phrase: "Import not possible here" },
  { name: "several files match", song: song({ action: "needs_choice", file: null, reason: "More than one file in ProPresenter is this song and StagePilot does not guess which to use.", choices: ["Songs / Holy Forever (Live).pro", "Songs / Holy Forever.pro"] }), key: "pick_one", chip: "Pick one", phrase: null },
  { name: "sections that have no group", song: song({ action: "blocked", file: null, mapping: MISSING, reason: "These sections have no group with that name in the song: Bridge 2. Nothing is made for this song." }), key: "cant_map", chip: "Can't map", phrase: "Missing: Bridge 2" },
  { name: "sections that have no group (only the reason says which)", song: song({ action: "blocked", file: null, reason: "These sections have no group with that name in the song: Tag, Outro. Nothing is made for this song." }), key: "cant_map", chip: "Can't map", phrase: "Missing: Tag, Outro" },
  { name: "no MultiTracks number", song: song({ action: "blocked", file: null, content_id: null, reason: "Playback did not give this song's MultiTracks number, so StagePilot cannot find it in ProPresenter." }), key: "no_mtid", chip: "No mtID", phrase: null },
  { name: "a rental that ran out", song: song({ action: "blocked", file: null, reason: "The rental of this song has run out in Playback." }), key: "cant_import", chip: "Can't import", phrase: "Rental ended" },
  { name: "no arrangement", song: song({ action: "blocked", file: null, reason: "Playback gave no arrangement (no sections) for this song, so there is nothing to copy." }), key: "cant_import", chip: "Can't import", phrase: "No arrangement" },
  { name: "a file that cannot be read", song: song({ action: "blocked", file: null, reason: "ProPresenter's file for this song could not be read, so nothing can be copied from it." }), key: "cant_import", chip: "Can't import", phrase: "File unreadable" },
  { name: "a Planning Center name ProPresenter does not have", song: song({ action: "blocked", file: null, reason: "ProPresenter does not have \"Holy Forever\" in its Songs library. Playback's data is needed to import it." }), key: "cant_import", chip: "Can't import", phrase: "Needs Playback data" },
  { name: "a reason it does not know", song: song({ action: "blocked", file: null, reason: "Something new." }), key: "cant_import", chip: "Can't import", phrase: null },
  { name: "no file has Playback's number and the import cannot be tried: the default waits for Continue", song: song({ action: "needs_fallback", file: null, reason: "ProPresenter does not have this song and it cannot be imported from here.", offer: { default: "same_title", text: "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names.", source: "Songs / Holy Forever.pro", other_id: 18885, file: "Holy Forever (1)" } }), key: "needs_choice", chip: "Your choice", phrase: "Default ready" },
  { name: "the same with no default at all", song: song({ action: "needs_fallback", file: null, reason: "ProPresenter does not have this song and it cannot be imported from here." }), key: "needs_choice", chip: "Your choice", phrase: "Pick another or skip" },
  { name: "a copy of the file of the same title (Continue)", song: song({ action: "copy", file: "Holy Forever (1)", via: "same_title" }), key: "new_copy", chip: "New copy", phrase: "Same title, other number" },
  { name: "a copy of the song the person picked (Continue)", song: song({ action: "copy", file: "Holy Forever (1)", via: "pick" }), key: "new_copy", chip: "New copy", phrase: "The song you picked" },
  { name: "a guess", song: song({ action: "copy", file: "Holy Forever (1)", guesses: [guess()] }), key: "check", chip: "Check", phrase: "Interlude (3rd use): 2nd group" },
  { name: "two guesses", song: song({ action: "copy", file: "Holy Forever (1)", guesses: [guess(), guess({ section: "Tag", position: 1, group_name: "Tag 2", group_index: 1 })] }), key: "check", chip: "Check", phrase: "Interlude (3rd use): 2nd group +1" },
];

describe("every status of the preview is ONE chip and at most one short phrase", () => {
  it.each(CASES)("$name: $chip", ({ song: made, key, chip, phrase }) => {
    const status = songStatus(made);
    expect(status.key).toBe(key);
    expect(status.word).toBe(chip);
    expect(status.phrase).toBe(phrase);
    expect(status.mark).not.toBe("");
  });

  it("keeps every phrase short: seven words at most, never a sentence", () => {
    for (const { song: made } of CASES) {
      const phrase = songStatus(made).phrase;
      if (phrase === null) continue;
      expect(phrase.split(/\s+/).length, phrase).toBeLessThanOrEqual(7);
      expect(phrase, phrase).not.toMatch(/[.!?]$/);
      expect(phrase, phrase).not.toMatch(/[.!?]\s/);
    }
  });

  it("every chip word is short, and is one of the documented words", () => {
    const words = Object.values(STATUS).map((entry) => entry.word);
    expect(words).toEqual(["In playlist", "Ready", "New copy", "Will import", "Can't import", "Pick one", "Can't map", "No mtID", "Check", "Skipped", "Your choice", "Other item"]);
    for (const word of words) expect(word.split(" ").length).toBeLessThanOrEqual(2);
  });

  it("uses the status tones: green for done, teal for news, red only for what stops a song, grey for skipped", () => {
    expect(Object.fromEntries(Object.entries(STATUS).map(([key, entry]) => [key, entry.tone]))).toEqual({
      in_playlist: "success", ready: "info", new_copy: "info", will_import: "info", cant_import: "danger", pick_one: "warning", cant_map: "danger", no_mtid: "danger", check: "info", skipped: "idle", needs_choice: "warning", not_a_song: "idle",
    });
  });

  it("Pick one lists the files, one each, and no sentence", () => {
    const status = songStatus(CASES.find((entry) => entry.key === "pick_one")!.song);
    expect(status.files).toEqual(["Songs / Holy Forever (Live).pro", "Songs / Holy Forever.pro"]);
    expect(status.phrase).toBeNull();
  });

  it("keeps the long sentences, and the guess lines, for the hover text and the screen reader", () => {
    const stopped = songStatus(CASES.find((entry) => entry.name === "not in ProPresenter, no Mac")!.song);
    expect(stopped.detail).toContain("Blocked: ProPresenter does not have this song and it cannot be imported from here. Importing a song needs a Mac");
    const guessed = songStatus(CASES.find((entry) => entry.name === "a guess")!.song);
    expect(guessed.detail).toContain("Interlude (3rd use) uses the 2nd");
    expect(songDetail(song({ action: "copy", file: "Holy Forever (1)" }))).toMatch(/^New copy/);
  });

  it("tells the person each song-information field of a copy and where its value comes from", () => {
    const detail = songDetail(song({ action: "copy", file: "Holy Forever (1)", metadata: ["Artist: Phil Wickham (from Playback).", "CCLI number: 7115744 (from Planning Center).", "CCLI number from Planning Center: check it. A wrong number can file a wrong usage report with CCLI."] }));
    expect(detail).toContain("Artist: Phil Wickham (from Playback).");
    expect(detail).toContain("CCLI number from Planning Center: check it.");
    expect(songDetail(song({ action: "copy", file: "Holy Forever (1)" }))).not.toContain("CCLI");
  });

  it("a song left out of the import is Skipped, whatever it was", () => {
    expect(songStatus(song({ action: "blocked", reason: "x" }), true)).toMatchObject({ key: "skipped", word: "Skipped", phrase: null });
  });

  it("a song already in the playlist is In playlist even with a guess (nothing is added)", () => {
    expect(songStatus(song({ action: "copy", already_in_playlist: true, guesses: [guess()] })).key).toBe("in_playlist");
  });
});

describe("the guess phrase", () => {
  it("is the section, its use, and the group, short; a group of another name is named", () => {
    expect(guessPhrase(guess())).toBe("Interlude (3rd use): 2nd group");
    expect(guessPhrase(guess({ group_name: "Tag" }))).toBe("Interlude (3rd use): 2nd \u201CTag\u201D group");
    expect(guessesPhrase([])).toBeNull();
  });
});

describe("the counts line", () => {
  it("is one line of counts in a fixed order, with zero counts left out", () => {
    expect(summaryLine(["new_copy", "in_playlist", "in_playlist", "cant_import", "pick_one"])).toBe("1 to add \u00B7 2 in playlist \u00B7 1 can't import \u00B7 1 pick one");
    expect(summaryLine(["ready", "check", "will_import", "cant_map", "no_mtid"])).toBe("3 to add \u00B7 1 can't map \u00B7 1 no mtID");
  });
  it("always says how many are added, even none", () => {
    expect(summaryLine(["in_playlist", "in_playlist"])).toBe("0 to add \u00B7 2 in playlist");
    expect(summaryLine([])).toBe("0 to add");
    expect(summaryLine(["skipped"])).toBe("0 to add");
  });
  it("counts as added only what the import would add", () => {
    expect((["ready", "new_copy", "will_import", "check"] as StatusKey[]).every(isToAdd)).toBe(true);
    expect((["in_playlist", "cant_import", "cant_map", "no_mtid", "pick_one", "skipped"] as StatusKey[]).some(isToAdd)).toBe(false);
  });
  it("heads the preview with the place instead of a sentence", () => {
    const plan = addPlan([]);
    expect(placeHeading(plan, "Worship", "End of Playlist")).toBe("Sunday Morning Service \u203A Worship");
    expect(placeHeading(plan, null, "End of Playlist")).toBe("Sunday Morning Service \u203A End of Playlist");
  });
});

describe("the result in a few words", () => {
  const done = (count: number) => Array.from({ length: count }, (_, i) => result(String(i), `Song ${i}`, "added"));
  it("says Done with the count, the differences, or where it stopped", () => {
    expect(resultHeading(report({ songs: done(3) })).text).toBe("Done: 3 added");
    expect(resultHeading(report({ songs: [result("1", "A", "already_there")] })).text).toBe("Done: nothing added");
    expect(resultHeading(report({ outcome: "done_with_differences", songs: done(3), differences: ["x"] })).text).toBe("3 added, 1 differs");
    expect(resultHeading(report({ outcome: "done_with_differences", songs: done(3), differences: ["x", "y"] })).text).toBe("3 added, 2 differ");
    const failed = report({ outcome: "stopped", songs: [result("1", "Holy Forever", "added"), result("2", "Battle Belongs", "failed")] });
    expect(resultHeading(failed).text).toBe("Stopped: Can't import \u201CBattle Belongs\u201D");
    expect(resultHeading(report({ outcome: "stopped", songs: [] })).text).toBe("Stopped");
  });
  it("says the whole-job stops in one short line", () => {
    expect(resultHeading(report({ outcome: "live_on_screen" })).text).toBe("Live on screen: clear it, then try again");
    expect(resultHeading(report({ outcome: "song_playing" })).text).toBe("Song playing: wait");
    for (const outcome of ["needs_library_open", "playlist_refused", "playlist_failed", "backup_failed", "not_reachable", "nothing_to_do"] as const) {
      const text = resultHeading(report({ outcome })).text;
      expect(text.split(/\s+/).length, text).toBeLessThanOrEqual(7);
      expect(text).not.toMatch(/\.$/);
    }
  });
  it("names a failed song's kind: Can't map for an unmapped one", () => {
    expect(resultWord({ status: "failed", code: "unmapped" })).toBe("Can't map");
    expect(resultWord({ status: "failed", code: null })).toBe("Can't import");
    expect(resultWord({ status: "failed", code: "wrong_song" })).toBe("Wrong song");
    expect(resultWord({ status: "added", code: null })).toBe("");
    expect(resultWord({ status: "not_loaded", code: "not_opened" })).toBe("Not opened");
    expect(resultWord({ status: "not_loaded", code: "not_authorised" })).toBe("Not authorised");
    expect(resultWord({ status: "not_loaded", code: null })).toBe("");
    expect(stoppedAt(report({ songs: [result("1", "A", "added")] }))).toBeNull();
  });
  it("shortens the read-back's lines to `Item 7: duration 80 \u2192 0`, and leaves what it does not know", () => {
    expect(differenceLine("Item 7 \"Gratitude\": its duration reads 0 now, it was 80.")).toBe("Item 7: duration 80 \u2192 0");
    expect(differenceLine("Item 3 \"Worship\": it is a song now, not a header.")).toBe("Item 3: header \u2192 song");
    expect(differenceLine("Item 2 \"Welcome\": it reads \"Welcome!\" now.")).toBe("Item 2: now \u201CWelcome!\u201D");
    expect(differenceLine("Item 5 \"Holy Forever (1)\": ProPresenter shows the arrangement \"Default\" instead of \"Playback\".")).toBe("Item 5: arrangement Playback \u2192 Default");
    expect(differenceLine("The playlist has 9 items now; 8 were written.")).toBe("Items: 8 written \u2192 9 now");
    expect(differenceLine("Something else happened.")).toBe("Something else happened");
  });
});

describe("a song that used a file without being asked", () => {
  const FILE = "Songs / Firm Foundation (Live).pro";
  const used = (over: Partial<AddSongsSong> = {}) => song({ action: "copy", file: "Firm Foundation (Live) (1)", chosen_by: "pick", chosen_file: FILE, choices: [FILE, "Songs / Firm Foundation.pro"], notes: ["Used \"Firm Foundation (Live)\": the file you picked."], ...over });

  it("says which file in place of its usual phrase, and its hover text has the engine's line", () => {
    const status = songStatus(used());
    expect([status.key, status.phrase]).toEqual(["new_copy", "Using \u201CFirm Foundation (Live)\u201D"]);
    expect(status.detail).toContain("Used \"Firm Foundation (Live)\": the file you picked.");
    expect(songStatus(used({ action: "reuse", chosen_by: "title" })).phrase).toBe("Using \u201CFirm Foundation (Live)\u201D");
    expect(songStatus(used({ action: "as_is" })).key).toBe("ready");
  });

  it("keeps the guess of a Check song and the words of a song that is stuck", () => {
    expect(songStatus(used({ guesses: [guess()] })).key).toBe("check");
    expect(songStatus(used({ action: "blocked", reason: "These sections have no group with that name in the song: Chorus. Nothing is made for this song." })).key).toBe("cant_map");
    expect(songStatus(song({ action: "copy", file: "Holy Forever (2)" })).phrase).toBe("Playback order, \u201C(2)\u201D");
  });
});

describe("the result as the Presenter Link's header says it", () => {
  it("is the result's own headline: Done: 3 added, 3 added, 1 differs, the song it stopped at", () => {
    expect(finishedWords(report({ songs: [result("1", "A", "added"), result("2", "B", "added"), result("3", "C", "added")] }))).toBe("Done: 3 added");
    expect(finishedWords(report({ outcome: "done_with_differences", songs: [result("1", "A", "added")], differences: ["x"] }))).toBe("1 added, 1 differs");
    expect(finishedWords(report({ outcome: "stopped", playlist_changed: false, songs: [result("1", "Battle Belongs", "failed")] }))).toBe("Stopped: Can't import \u201CBattle Belongs\u201D");
    expect(finishedWords(report({ outcome: "live_on_screen", playlist_changed: false }))).toBe("Live on screen: clear it, then try again");
  });

  it("says Stopped: nothing changed when the job stopped without a song to name and the playlist was not written", () => {
    expect(finishedWords(report({ outcome: "stopped", playlist_changed: false, songs: [] }))).toBe("Stopped: nothing changed");
    // The playlist WAS written: it must not claim nothing changed.
    expect(finishedWords(report({ outcome: "stopped", playlist_changed: true, songs: [] }))).toBe("Stopped");
  });

  it("a job that ended with no answer at all is just Stopped", () => {
    expect(finishedWords(null)).toBe("Stopped");
  });
});

describe("the result says what was done and what waits for a choice", () => {
  const added = (n: number) => Array.from({ length: n }, (_, i) => result(`a${i}`, `Song ${i}`, "added"));
  const waiting = (n: number) => Array.from({ length: n }, (_, i) => result(`w${i}`, `Waiting ${i}`, "needs_choice"));

  it("2 added, 1 needs your choice (never Done, never Stopped)", () => {
    expect(resultHeading(report({ outcome: "done", songs: [...added(2), ...waiting(1)] })).text).toBe("2 added, 1 needs your choice");
    expect(resultHeading(report({ outcome: "done", songs: [...added(3), ...waiting(2)] })).text).toBe("3 added, 2 need your choice");
    expect(resultHeading(report({ outcome: "needs_choice", songs: waiting(1) })).text).toBe("0 added, 1 needs your choice");
    expect(resultHeading(report({ outcome: "done_with_differences", differences: ["x"], songs: [...added(1), ...waiting(1)] })).text).toBe("1 added, 1 needs your choice, 1 differs");
    expect(resultHeading(report({ outcome: "done", songs: added(2) })).text).toBe("Done: 2 added");
  });

  it("the chip of a song that waits says so, and a failure keeps its own word", () => {
    expect(resultWord({ status: "needs_choice", code: "search_empty" })).toBe("Needs your choice");
    expect(resultWord({ status: "failed", code: "unmapped" })).toBe("Can't map");
  });
});

describe("the chip of a song's warning", () => {
  it("says to click only when one click is the whole advice, never when something went live", () => {
    const click = "ProPresenter may refuse to show Holy Forever until you click it once in the playlist, or restart ProPresenter.";
    const refused = "ProPresenter says this song is not authorised by MultiTracks; it may refuse to show.";
    const live = "ProPresenter put something on the output while StagePilot was adding songs (slides), at \"Holy Forever\". StagePilot stopped and cleared nothing, because someone may be live. Look at ProPresenter's outputs, then press Try again.";
    expect(warningChip(click).word).toBe("Click it once");
    expect(warningChip(refused).word).toBe("Not authorised");
    expect(warningChip(`${refused} ${click}`).word).toBe("Not authorised");
    expect(warningChip(live).word).toBe("Check the screen");
    expect(warningChip(`${click} ${live}`).word).toBe("Check the screen");
  });
});
