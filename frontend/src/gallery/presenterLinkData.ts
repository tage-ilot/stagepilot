// Made-up data for the Presenter Link states of the section gallery: no real computer, playlist or song. No backend is asked: the section
// is given a `PresenterApi` that answers from here, so every state is reached by pressing the real buttons.
import type { PresenterApi } from "../hooks/presenterApi";
import type { PlaybackLibraryController } from "../hooks/usePlaybackLibrary";
import type { AddSongsJob, AddSongsPlan, AddSongsReport, AddSongsSong, ProPresenterPlaylist, TitleFound } from "../propresenterLink";
import type { LibraryPlan, LibraryPlanSong, LibrarySong, Song } from "../types";
import { libraryController, libraryOf } from "./fixtures";

const SAME_TITLE_OFFER = { default: "same_title" as const, text: "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names.", source: "Songs / I Thank God.pro", other_id: 18885, file: "I Thank God (1)" };

export const PLAYLISTS: ProPresenterPlaylist[] = [
  { id: "PL-SUNDAY", name: "Sunday Morning Service", folder: null, headers: ["Welcome", "Worship", "Message", "Closing"] },
  { id: "PL-TWICE", name: "Easter (two Worship headers)", folder: null, headers: ["Welcome", "Worship", "Message", "Worship"] },
  { id: "PL-WED", name: "Wednesday Night", folder: null, headers: [] },
  { id: "PL-YOUTH", name: "Youth Night", folder: "Special services", headers: ["Games", "Worship"] },
];

// ---- the loaded plan: the Planning Center names ------------------------------------------------------------------------------
const NAMES = ["Holy Forever", "Battle Belongs", "Gratitude", "Firm Foundation"];
const song = (title: string, order: number): Song => ({ id: `pc-${order}`, title, duration_seconds: 300, order, is_generic: false, source_song_id: null });
export const PLAN_NAMES = { songs: NAMES.map(song) };
/** A plan none of whose names ProPresenter has. */
export const NONE_IN_PROPRESENTER: Record<string, TitleFound> = { "Holy Forever": "missing", "Battle Belongs": "missing", "Gratitude": "missing", "Firm Foundation": "missing" };
/** A plan whose names ProPresenter has, except the last one. */
export const NAMES_IN_PROPRESENTER: Record<string, TitleFound> = { "Holy Forever": "found", "Battle Belongs": "found", "Gratitude": "found", "Firm Foundation": "missing" };

// ---- Playback's setlist: the same songs, with number, key and order ----------------------------------------------------------
// `id` is the MultiTracks Song Master ID (the number ProPresenter shows as MTID: 4 to 6 digits, `content_id`). Playback's own song number
// (`setlist_song_id`, a long number) is different on purpose: the cards must show the first and never the second.
const SET: { title: string; key: string; arrangement: string; id: number | null; sections: string[] }[] = [
  { title: "Holy Forever", key: "G", arrangement: "Radio", id: 43302, sections: ["Count Off", "Intro", "Verse 1", "Chorus", "Verse 2", "Chorus", "Bridge", "Chorus"] },
  { title: "Battle Belongs", key: "Ab", arrangement: "Long ending", id: 23126, sections: ["Count Off", "Intro", "Verse 1", "Chorus", "Interlude", "Verse 2", "Chorus", "Outro"] },
  { title: "Gratitude", key: "A", arrangement: "Default", id: 31877, sections: ["Count Off", "Verse 1", "Chorus", "Verse 2", "Chorus"] },
  { title: "Firm Foundation", key: "E", arrangement: "Default", id: 8412, sections: ["Verse 1", "Chorus", "Verse 2", "Chorus", "Bridge"] },
  // The songs only the all-statuses preview uses.
  { title: "Living Hope", key: "D", arrangement: "Default", id: 21874, sections: ["Count Off", "Verse 1", "Chorus", "Verse 2", "Chorus"] },
  { title: "Graves Into Gardens", key: "B", arrangement: "Default", id: 24017, sections: ["Count Off", "Verse 1", "Chorus", "Bridge 2", "Chorus"] },
  { title: "Goodness of God", key: "Bb", arrangement: "Default", id: null, sections: ["Count Off", "Verse 1", "Chorus", "Verse 2", "Chorus"] },
  { title: "What a Beautiful Name", key: "D", arrangement: "Default", id: 27363, sections: ["Count Off", "Verse 1", "Chorus", "Interlude", "Interlude", "Interlude", "Chorus"] },
  { title: "Great Are You Lord", key: "C", arrangement: "Default", id: 12988, sections: ["Count Off", "Verse 1", "Chorus", "Verse 2", "Chorus"] },
  { title: "Build My Life", key: "E", arrangement: "Default", id: 19405, sections: ["Count Off", "Verse 1", "Chorus", "Verse 2", "Chorus", "Bridge"] },
];
/** Playback's own song number for the song at `index`: long, and never the number a card shows. */
const SETLIST_ID = (index: number) => 30_389_715 + index;
const REF = (index: number) => String(SETLIST_ID(index));
const librarySong = (item: (typeof SET)[number], index: number): LibrarySong => ({
  setlist_song_id: SETLIST_ID(index), content_id: item.id, position: index + 1, title: item.title, key: item.key, key_original: item.key,
  // The first song's key was changed in Playback an hour ago: its card says "(was F)".
  key_was: index === 0 ? "F" : null, key_changed_at: index === 0 ? new Date(Date.now() - 3_600_000).toISOString() : null, has_waveform: false, bpm: 72,
  scan_length_s: 300, countdown_length_s: 300, length_source: "last_measure", arrangement: item.arrangement, section_count: item.sections.length,
  sections: item.sections.map((name, i) => ({ name, start: i * 20, end: i * 20 + 19 })), artwork: null, rental_expires_utc: null, lyric_cue_count: 0, lyric_cue_max_slide: null,
});
const planSong = (item: (typeof SET)[number], index: number): LibraryPlanSong => ({
  key: `k${index + 1}`, title: item.title, plan_position: index + 1, plan_seconds: 300, plan_key: null, status: "matched", confidence: "exact", library: librarySong(item, index), candidate: null, pair_choices: [],
});
/** The setlist with its first `count` songs (four, or all ten for the preview with every status). */
export const setlistOf = (count = 4): LibraryPlan => ({
  enabled: true, state: "ready", message: null, plan_date: "2026-11-22", setlist: { id: 1, title: "Sunday set", date: "2026-11-22", songs: count },
  newest: null, stale: false, checked_at: null, songs: SET.slice(0, count).map(planSong), playback_only: [], chosen: false, setlists: [],
});
export const SETLIST: LibraryPlan = setlistOf();
/** The Library Link with Playback's songs, or without any data (not installed). */
export const withPlayback = (count = 4): PlaybackLibraryController => ({ ...libraryController(libraryOf("ready")), plan: setlistOf(count) });
export const withoutPlayback = (): PlaybackLibraryController => libraryController(libraryOf("not_installed"));

// ---- what the routes answer --------------------------------------------------------------------------------------------------
const WILL_FOLLOW = { works: true, code: "cues", text: "Following by Playback cues", advice: null };
const NO_LYRIC_CUES = { works: false, code: "no_cues", text: "Not available: Playback has no lyric cues for this song", advice: "In Playback open the song, Lyrics Bus, and choose a ProPresenter 1 Line Template. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet." };
const row = (over: Partial<AddSongsSong> & Pick<AddSongsSong, "ref_id" | "title">): AddSongsSong => ({
  auto_presenter: over.action && over.action !== "copy" && over.action !== "reuse" ? { works: false, code: "not_in_playlist", text: "Not in the ProPresenter playlist", advice: null } : WILL_FOLLOW,
  position: 1, content_id: null, content_type_id: null, action: "copy", file: `${over.title} (1)`, source: `Songs / ${over.title}.pro`, import_as: null, reason: null, choices: [], offer: null, via: null, chosen_by: null, chosen_file: null, notes: [], groups: [], arrangement: [], arrangement_name: null, metadata: [], mapping: [], guesses: [], sections: 7, key: null, already_in_playlist: false, ...over,
});
const planOf = (songs: AddSongsSong[]): AddSongsPlan => {
  const stuck = songs.filter((s) => s.action === "blocked" || s.action === "needs_choice").length;
  const notSongs = songs.filter((s) => s.action === "not_a_song").length;
  return {
    plan_id: "0123456789abcdef0123456789abcdef",
    playlist: { id: "PL-SUNDAY", name: "Sunday Morning Service", folder: null, place: "at the end of the section under the header \"Worship\"", insert_at: 4, total_items: 9, before: "Welcome song", after: "Message", untouched: 9, blocked: null, items_hash: "abc" },
    songs, to_add: songs.length - stuck - notSongs, stuck, needs_choice: 0, preflight: null, can_apply: songs.length - stuck - notSongs > 0, propresenter: "ProPresenter 19.0.1 (API v1)", can_import: true, warnings: [],
  };
};
const GUESS = { section: "Interlude", position: 3, uses: 3, group_name: "Interlude", group_index: 2, groups: 2, rule: "last_reused", text: "Interlude (3rd use) uses the 2nd \"Interlude\" group: check it in ProPresenter." };

/** Four Playback songs: one needs a guess (still goes in), one cannot be added (the preview stops there). */
export const PREVIEW_PLAYBACK_STOPPED = planOf([
  row({ ref_id: REF(0), title: "Holy Forever", content_id: 43302, key: "G", mapping: [{ section: "Verse 1", group: "Verse 1", how: "full", line: null }] }),
  row({ ref_id: REF(1), title: "Battle Belongs", content_id: 23126, key: "Ab", auto_presenter: NO_LYRIC_CUES, file: "Battle Belongs (2)", guesses: [GUESS], mapping: [{ section: "Interlude", group: "Interlude", how: "guessed", line: GUESS.text }] }),
  row({ ref_id: REF(2), title: "Gratitude", content_id: 31877, key: "A", action: "reuse", file: "Gratitude (1)" }),
  row({ ref_id: REF(3), title: "Firm Foundation", content_id: 8412, key: "E", action: "blocked", file: null, reason: "These sections have no group with that name in the song: Bridge. Nothing is made for this song." }),
]);
/** The same four with Gratitude as a Playback item that is not a song (a soundbed, content type 33): a plain row, nothing to import, no pick and no failure; the blocked song still stops the preview. */
export const PREVIEW_NOT_A_SONG = planOf(PREVIEW_PLAYBACK_STOPPED.songs.map((s) => (s.title === "Gratitude"
  ? row({ ref_id: REF(2), title: "Soft Piano Soundbed", content_id: 70, content_type_id: 33, action: "not_a_song", file: null, source: null, reason: "Playback item, not a song: nothing to import." })
  : s)));
/** The preview with EVERY status (the four of Hunter's screenshot first, then the rest): one chip and at most one short phrase each. */
const MAC = "ProPresenter does not have this song and it cannot be imported from here. Importing a song needs a Mac; this computer is not one.";
export const PREVIEW_ALL_STATUSES = planOf([
  row({ ref_id: REF(0), title: "Holy Forever", content_id: 43302, key: "G", action: "reuse", file: "Holy Forever (1)", already_in_playlist: true }),
  row({ ref_id: REF(1), title: "Battle Belongs", content_id: 23126, key: "Ab", action: "blocked", file: null, reason: MAC }),
  row({ ref_id: REF(2), title: "Gratitude", content_id: 31877, key: "A", action: "reuse", file: "Gratitude (1)", already_in_playlist: true }),
  row({ ref_id: REF(3), title: "Firm Foundation", content_id: 8412, key: "E", action: "needs_choice", file: null, reason: "Two files are this song. Pick one.", choices: ["Songs / Firm Foundation (Live).pro", "Songs / Firm Foundation.pro"] }),
  row({ ref_id: REF(4), title: "Living Hope", content_id: 21874, key: "D", action: "import_then_copy", file: "Living Hope (1)", import_as: "Living Hope" }),
  row({ ref_id: REF(5), title: "Graves Into Gardens", content_id: 24017, key: "B", action: "blocked", file: null, reason: "These sections have no group with that name in the song: Bridge 2. Nothing is made for this song.", mapping: [{ section: "Bridge 2", group: null, how: "missing", line: "No group called Bridge 2." }] }),
  row({ ref_id: REF(6), title: "Goodness of God", content_id: null, key: "Bb", action: "blocked", file: null, reason: "Playback did not give this song's MultiTracks number, so StagePilot cannot find it in ProPresenter." }),
  row({ ref_id: REF(7), title: "What a Beautiful Name", content_id: 27363, key: "D", file: "What a Beautiful Name (1)", guesses: [GUESS], mapping: [{ section: "Interlude", group: "Interlude", how: "guessed", line: GUESS.text }] }),
  row({ ref_id: REF(8), title: "Great Are You Lord", content_id: 12988, key: "C", action: "reuse", file: "Great Are You Lord (1)" }),
  row({ ref_id: REF(9), title: "Build My Life", content_id: 19405, key: "E", file: "Build My Life (2)" }),
]);
/** The four songs where one is not importable yet and the preview stops; the checks before the screen is used come with it. */
const PREFLIGHT_NOT_READY = { ready: false, checks: [
  { id: "screen_unlocked", state: "not_ready" as const, text: "The screen of the ProPresenter computer is locked.", do_this: "Unlock the ProPresenter computer's screen, then press Continue." },
  { id: "may_control", state: "ready" as const, text: "StagePilot may control ProPresenter (Accessibility and Automation).", do_this: null },
  { id: "search_reachable", state: "unknown" as const, text: "StagePilot could not read what ProPresenter is showing on screen.", do_this: null },
] };
const PREFLIGHT_READY = { ready: true, checks: [
  { id: "screen_unlocked", state: "ready" as const, text: "The screen of the ProPresenter computer is unlocked.", do_this: null },
  { id: "may_control", state: "ready" as const, text: "StagePilot may control ProPresenter (Accessibility and Automation).", do_this: null },
  { id: "search_reachable", state: "ready" as const, text: "ProPresenter answers and shows nothing on screen, so its Search can be opened.", do_this: null },
] };
const withImport = (preflight: NonNullable<AddSongsPlan["preflight"]>): AddSongsPlan => ({ ...PREVIEW_PLAYBACK_STOPPED, preflight, songs: PREVIEW_PLAYBACK_STOPPED.songs.map((s) => (s.title === "Holy Forever" ? { ...s, action: "import_then_copy" as const, file: "Holy Forever (1)", import_as: "Holy Forever", offer: SAME_TITLE_OFFER } : s)) });
export const PREVIEW_PREFLIGHT_NOT_READY = withImport(PREFLIGHT_NOT_READY);
export const PREVIEW_PREFLIGHT_READY = withImport(PREFLIGHT_READY);
/** The same four with nothing blocked: the one button goes on and adds them. */
export const PREVIEW_PLAYBACK_CLEAN = planOf(PREVIEW_PLAYBACK_STOPPED.songs.map((s) => (s.action === "blocked" ? { ...s, action: "copy" as const, file: "Firm Foundation (1)", reason: null } : s)));
// ---- "Pick one": the person chooses the song's file on its card ------------------------------------------------------------------
const FIRM_FILES = ["Songs / Firm Foundation (Live).pro", "Songs / Firm Foundation.pro"];
const firm = (over: Partial<AddSongsSong>): AddSongsSong => row({ ref_id: REF(3), title: "Firm Foundation", content_id: 8412, key: "E", ...over });
/** The four songs with Firm Foundation as given and Battle Belongs unable to import, so the preview stops there and the cards stay to be looked at. */
const withFirm = (song: AddSongsSong) => planOf(PREVIEW_PLAYBACK_STOPPED.songs.map((s) => (s.title === "Firm Foundation" ? song : s.title === "Battle Belongs" ? row({ ref_id: REF(1), title: "Battle Belongs", content_id: 23126, key: "Ab", action: "blocked", file: null, reason: MAC }) : s)));
/** Two files are this song and the name rule cannot tell: the card asks. */
export const PREVIEW_PICK_ONE = withFirm(firm({ action: "needs_choice", file: null, source: null, reason: "Two files are this song. Pick one.", choices: FIRM_FILES }));
/** The person pressed the first file. */
export const PREVIEW_PICKED = withFirm(firm({
  file: "Firm Foundation (Live) (1)", source: FIRM_FILES[0]!, choices: FIRM_FILES, chosen_by: "pick", chosen_file: FIRM_FILES[0]!,
  notes: ["Used \"Firm Foundation (Live)\": the file you picked."], mapping: [{ section: "Verse 1", group: "Verse 1", how: "full", line: null }],
}));
/** The name rule decided: only one file is named like the Playback title, so nobody was asked. */
export const PREVIEW_PICKED_BY_NAME = withFirm(firm({
  file: "Firm Foundation (1)", source: FIRM_FILES[1]!, choices: FIRM_FILES, chosen_by: "title", chosen_file: FIRM_FILES[1]!,
  notes: ["Used \"Firm Foundation\": its name matches the Playback title."], mapping: [{ section: "Verse 1", group: "Verse 1", how: "full", line: null }],
}));

/** Planning Center names: the three ProPresenter has go in as they are; the fourth cannot be ticked so it is not asked for. */
export const PREVIEW_NAMES = planOf(["Holy Forever", "Battle Belongs", "Gratitude"].map((title, i) => row({ ref_id: `t${i + 1}`, title, action: "as_is", file: title, source: `Songs / ${title}.pro`, sections: 0 })));

const done = (over: Partial<AddSongsReport> = {}): AddSongsReport => ({
  outcome: "done", message: "Added 4 song(s) to the playlist \"Sunday Morning Service\" and read it back: all as planned.", version: "ProPresenter 19.0.1 (API v1)",
  backup: "/home/church/.config/StagePilot/propresenter-playlist-backups/Sunday Morning Service-20261122-081500.json", songs: [], differences: [], playlist_changed: true, ...over,
});
const resultOf = (ref_id: string, title: string, status: AddSongsReport["songs"][number]["status"], text = "Added to the playlist.", guesses: AddSongsReport["songs"][number]["guesses"] = []) => ({ auto_presenter: status === "added" || status === "already_there" ? WILL_FOLLOW : NO_LYRIC_CUES, ref_id, title, status, file: `${title} (1)`, text, code: null, guesses, do_this: null, offer: null, warning: null, via: null });
const job = (over: Partial<AddSongsJob>): AddSongsJob => ({ id: "fedcba9876543210fedcba9876543210", plan_id: "0123456789abcdef0123456789abcdef", state: "running", started_at: "2026-11-22T08:15:00Z", steps: [], songs: [], events: [], report: null, error: null, ...over });

export const JOB_RUNNING = job({
  steps: [{ step: "check", state: "done", text: "ProPresenter says: ProPresenter 19.0.1.", notes: [] }, { step: "backup", state: "done", text: "Saved the playlist.", notes: [] }, { step: "library", state: "done", text: "The Playback library is there.", notes: [] }, { step: "playlist", state: "running", text: "Writing the playlist.", notes: [] }],
  songs: [
    { ref_id: REF(0), title: "Holy Forever", steps: [{ step: "copy", state: "done", text: "Made \"Holy Forever (1)\" in the Playback library.", notes: [] }], result: null },
    { ref_id: REF(1), title: "Battle Belongs", steps: [{ step: "copy", state: "running", text: "Making the copy from \"Songs / Battle Belongs.pro\".", notes: [] }], result: null },
    { ref_id: REF(2), title: "Gratitude", steps: [], result: null },
    { ref_id: REF(3), title: "Firm Foundation", steps: [], result: null },
  ],
  events: [{ song: REF(1), step: "copy", state: "running", text: "Making the copy from \"Songs / Battle Belongs.pro\".", elapsed_ms: 0, took_ms: null }],
});
// ---- item 12: a song that cannot be done never stops the others ----------------------------------------------------------------
const SUNDAY = ["I Thank God", "Goodness of God", "Fathers House"];
/** A result row of a song that waits for its choice: the real reason, the Do this line and the offer. */
const waiting = (index: number, title: string, code: string, text: string, do_this: string, offer: AddSongsReport["songs"][number]["offer"] = SAME_TITLE_OFFER): AddSongsReport["songs"][number] => ({ ...resultOf(REF(index), title, "needs_choice", text), file: null, code, do_this, offer });
const IMPORT_FAILED = waiting(0, "I Thank God", "search_empty", "ProPresenter's Search found no single song for MultiTracks number 28708.", "Check the MultiTracks login in ProPresenter's Search, or press Continue to use the default.");
const sundayResult = (first: AddSongsReport["songs"][number], over: Partial<AddSongsReport> = {}): AddSongsReport => done({
  message: "2 added, 1 needs your choice. Added 2 song(s) to the playlist \"Sunday Morning Service\" and read it back: all as planned.",
  songs: [first, resultOf(REF(1), SUNDAY[1]!, "added"), resultOf(REF(2), SUNDAY[2]!, "added")], ...over,
});
const finished = (report: AddSongsReport): AddSongsJob => job({ state: "done", report });
export const JOB_DONE = finished(done({ songs: ["Holy Forever", "Battle Belongs", "Gratitude", "Firm Foundation"].map((t, i) => resultOf(REF(i), t, "added", "Added to the playlist.", i === 1 ? [GUESS] : [])) }));
export const JOB_DONE_NAMES = finished(done({ message: "Added 3 song(s) to the playlist \"Sunday Morning Service\" and read it back: all as planned.", songs: ["Holy Forever", "Battle Belongs", "Gratitude"].map((t, i) => resultOf(`t${i + 1}`, t, "added", "Found in the Songs library; it goes in as it is.")) }));
/** Three songs went in and the read-back found one thing different. */
export const JOB_DIFFERS = finished(done({
  outcome: "done_with_differences", message: "Added 3 song(s) to the playlist \"Sunday Morning Service\", but ProPresenter shows 1 difference(s) from the plan.",
  songs: ["Holy Forever", "Battle Belongs", "Gratitude"].map((t, i) => resultOf(REF(i), t, "added")), differences: ["Item 7 \"Message\": its duration reads 0 now, it was 80."],
}));
/** The job stopped at a song it could not import; the others were not tried. */
export const JOB_STOPPED = finished(done({
  outcome: "stopped", message: "Stopped at \"Battle Belongs\": ProPresenter does not have this song and it cannot be imported from here. Nothing was added to the playlist.", playlist_changed: false,
  songs: [resultOf(REF(0), "Holy Forever", "skipped", "Left out: the job stopped first."), resultOf(REF(1), "Battle Belongs", "failed", "ProPresenter does not have this song and it cannot be imported from here."), resultOf(REF(2), "Gratitude", "not_tried", "Not reached.")],
}));
/** Sunday on the rig: the first song's import failed, the other two are in the playlist: `2 added, 1 needs your choice`, the default is the file of the same title. */
export const JOB_NEEDS_CHOICE = finished(sundayResult(IMPORT_FAILED));
/** No other file maps every section of Playback by its name: no default (a song with no lyrics is never made), the alternatives stay. */
export const JOB_NO_DEFAULT = finished(sundayResult(waiting(0, "I Thank God", "search_empty", "ProPresenter's Search found no single song for MultiTracks number 28708.", "Try the import again, pick another song or skip it.", { default: null, text: "No other ProPresenter song maps every section of Playback by its name. Try the import again, pick another ProPresenter song, or skip this song.", source: null, other_id: null, file: null })));
/** The real reason of each: the screen locked, StagePilot not allowed to control ProPresenter, the MultiTracks login. Said once for the songs that need the screen. */
export const JOB_REASONS = finished(done({
  message: "1 added, 3 need your choice. Added 1 song(s) to the playlist \"Sunday Morning Service\" and read it back: all as planned.",
  songs: [
    waiting(0, "Holy Forever", "screen_locked", "The screen of the ProPresenter computer is locked.", "Unlock the ProPresenter computer's screen, then press Continue."),
    waiting(1, "Battle Belongs", "no_access", "StagePilot is not allowed to control ProPresenter on screen.", "On the ProPresenter computer allow StagePilot in System Settings > Privacy & Security > Accessibility, then press Continue."),
    waiting(2, "Gratitude", "login_needed", "ProPresenter's Search has no MultiTracks source to look in: the MultiTracks login is probably missing.", "In ProPresenter open Search and sign in to MultiTracks, then try the import again."),
    resultOf(REF(3), "Firm Foundation", "added"),
  ],
}));
/** The second apply (Continue) ended: the copy of the file of the same title is in, the two others stay as they are. */
export const JOB_CONTINUED = finished(done({
  message: "Added 1 song(s) to the playlist \"Sunday Morning Service\" and read it back: all as planned.",
  songs: [{ ...resultOf(REF(0), "I Thank God", "added", "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names."), via: "same_title" as const }, resultOf(REF(1), SUNDAY[1]!, "already_there"), resultOf(REF(2), SUNDAY[2]!, "already_there")],
}));
/** MultiTracks has not authorised a song's file (ProPresenter answers 403): a warning beside it, the song is in the playlist. */
export const JOB_NOT_AUTHORISED = finished(done({
  songs: [resultOf(REF(0), "Holy Forever", "added"), { ...resultOf(REF(1), "Battle Belongs", "added"), warning: "ProPresenter says this song is not authorised by MultiTracks; it may refuse to show." }, resultOf(REF(2), "Gratitude", "added"), resultOf(REF(3), "Firm Foundation", "added")],
}));
export const JOB_LIVE = finished(done({ outcome: "live_on_screen", message: "ProPresenter is showing something on screen (slide). Clear it or wait, then press Try again. Nothing was changed.", playlist_changed: false, backup: null, songs: [resultOf(REF(3), "Firm Foundation", "failed", "ProPresenter is showing something on screen (slide). Clear it or wait, then press Try again.")] }));
export const JOB_LIBRARY = finished(done({ outcome: "needs_library_open", message: "ProPresenter has not loaded the new songs yet. Nothing was added to the playlist.", playlist_changed: false, songs: [resultOf(REF(0), "Holy Forever", "not_loaded", "ProPresenter has not loaded this copy yet.")] }));

export const SONG_FILES = ["Songs / Firm Foundation.pro", "Songs / Goodness of God.pro", "Songs / I Thank God.pro", "Songs / Living Hope.pro"];

// ---- the answers one state gives --------------------------------------------------------------------------------------------
export interface Scenario {
  playlists?: ProPresenterPlaylist[];
  /** What ProPresenter's Songs library has, by title (a title left out is `found`). */
  titles?: Record<string, TitleFound>;
  /** The preview, per press (the last one repeats). `"hang"`: it never answers. */
  previews?: (AddSongsPlan | "hang")[];
  /** The job each apply starts, per apply (the last one repeats). */
  jobs?: AddSongsJob[];
  /** The files of ProPresenter's Songs library the chooser lists. */
  songFiles?: string[];
}
const nth = <T,>(list: T[], n: number): T => list[Math.min(n, list.length - 1)]!;

/** An in-memory StagePilot for the gallery: it answers like the routes would, and counts presses so Try again gets a second answer. */
export function madeUpPresenterApi(scenario: Scenario = {}): PresenterApi {
  let previews = 0;
  let applies = 0;
  return {
    playlists: async () => ({ playlists: scenario.playlists ?? PLAYLISTS }),
    titles: async (titles) => ({ titles: titles.map((title) => ({ title, state: scenario.titles?.[title] ?? "found" })) }),
    preview: async () => {
      const next = nth(scenario.previews ?? [PREVIEW_PLAYBACK_CLEAN], previews);
      previews += 1;
      return next === "hang" ? new Promise<AddSongsPlan>(() => undefined) : next;
    },
    apply: async () => { applies += 1; return { job_id: "fedcba9876543210fedcba9876543210", plan_id: "0123456789abcdef0123456789abcdef", state: "running" as const }; },
    job: async () => nth(scenario.jobs ?? [JOB_RUNNING], Math.max(0, applies - 1)),
    songFiles: async () => ({ files: scenario.songFiles ?? SONG_FILES }),
  };
}
