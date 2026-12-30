import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { presenterLinkReady, type AddSongsRow } from "../components/addSongsSongs";
import { resultHeading } from "../components/addSongsStatus";
import { fileWords, guessAnnouncement, IMPORTING, isStuck, liveText, LINK_NOT_READY_WORDS, PLAYING_WORDS, stuckReason } from "../components/addSongsWording";
import { describeError } from "../errorText";
import type { AddSongsFallbackRequest, AddSongsJob, AddSongsPlan, AddSongsPreviewRequest, ProPresenterPlaylist } from "../propresenterLink";
import type { ProPresenterLinkController } from "./useProPresenterLink";
import { usePresenterApi } from "./presenterApi";
import { forgetFile, rememberedFile, rememberFile } from "./songFilePicks";
import { useTitleLookup } from "./useTitleLookup";

/**
 * In this browser only (never sent anywhere, never saved in StagePilot's settings): the last playlist chosen, and per playlist the section
 * that was last USED FOR AN IMPORT (choosing a section alone does not remember it). `""` is End of Playlist.
 */
export const ADD_SONGS_CHOICE_KEY = "stagepilot.propresenter.add-songs-choice";
/** The Section box's value for End of Playlist (the route's `place: "end"`): the only option of a playlist with no section header. */
export const PLACE_END = "";
/** How often a running job is looked at. */
export const JOB_POLL_MS = 1000;
const POLL_FAILS_BEFORE_SAYING = 4;

/** `choose`: nothing asked yet. `previewed`: the one button made a preview and STOPPED (something needs a decision, or nothing can be added). */
export type AddSongsPhase = "choose" | "previewing" | "previewed" | "applying" | "finished";

/** Why a row cannot be ticked: Playback gave it no number, ProPresenter has no song with this title, or it has two. */
export type RowBlock = "unnamed" | "missing" | "several";

interface Remembered { playlist_id: string; places: Record<string, string> }

function remembered(): Remembered {
  try {
    const value = JSON.parse(window.localStorage.getItem(ADD_SONGS_CHOICE_KEY) ?? "null") as Partial<Remembered> | null;
    const places = value?.places && typeof value.places === "object" && !Array.isArray(value.places)
      ? Object.fromEntries(Object.entries(value.places).filter((entry): entry is [string, string] => typeof entry[1] === "string"))
      : {};
    return { playlist_id: typeof value?.playlist_id === "string" ? value.playlist_id : "", places };
  } catch {
    return { playlist_id: "", places: {} };
  }
}
function remember(change: Partial<Remembered>) {
  const next = { ...remembered(), ...change };
  try { window.localStorage.setItem(ADD_SONGS_CHOICE_KEY, JSON.stringify(next)); } catch { /* the choice lasts while the section is on screen */ }
}
/** A playlist with no section header has one place, the end; with headers the songs go in a section (never "the end" as a separate place). */
export const hasSections = (playlist: Pick<ProPresenterPlaylist, "headers"> | null | undefined): boolean => Boolean(playlist?.headers.length);
/** The names a section for songs usually has, as a whole word in any case ("Worship Set", not "Songstress"). */
const SONG_SECTION = /\b(worship|songs|praise|music)\b/i;
/**
 * The section the songs went to last time in this playlist while it still has it, else the ONE section with a usual song name, else (none, or
 * more than one) its LAST section (the same place as the end); End of Playlist only when it has no section.
 */
export function defaultPlace(playlist: ProPresenterPlaylist | null | undefined): string {
  if (!playlist || !hasSections(playlist)) return PLACE_END;
  const place = remembered().places[playlist.id];
  if (place && playlist.headers.includes(place)) return place;
  const forSongs = playlist.headers.filter((header) => SONG_SECTION.test(header));
  return forSongs.length === 1 ? forSongs[0]! : playlist.headers[playlist.headers.length - 1]!;
}

export interface AddSongsProblem { message: string; code: string | null }

/**
 * The words for a refusal. The routes answer `{detail, code}` and write `detail` for an operator (even for a 502 such as "ProPresenter did
 * not answer"), so a coded answer is shown as sent; anything else (a transport error, a bare status) gets the plain sentences of `describeError`.
 */
export function problemOf(cause: unknown, fallback: string): AddSongsProblem {
  const code = typeof (cause as { code?: unknown } | null)?.code === "string" ? (cause as { code: string }).code : null;
  const status = (cause as { status?: unknown } | null)?.status;
  if (code && cause instanceof Error && typeof status === "number" && status !== 401 && status !== 403 && /\s/.test(cause.message) && cause.message.length <= 300 && !/[{}<>]/.test(cause.message)) {
    return { message: cause.message, code };
  }
  return { message: describeError(cause, fallback), code };
}

/**
 * The state of the Presenter Link section: which songs (the list's rows, whichever source they come from), which playlist and section, the
 * preview, the running job and its result. ONE press (`run`) makes the preview and, when nothing in it is blocked, applies it at once; if
 * anything is blocked or needs a decision it stops after the preview with the reason, and only `skipAndAdd` goes on without those songs.
 * Nothing is written to ProPresenter by anything here except `start`, and `start` only runs on the preview just made. Ticks belong to a song
 * (its title), not to a row, so the list swapping from Planning Center names to Playback's songs keeps them. The last playlist and place are
 * kept in this browser.
 */
export function useAddSongs({ rows, link, playing }: { rows: AddSongsRow[]; link: ProPresenterLinkController; playing: boolean }) {
  const linkReady = presenterLinkReady(link);
  const stagepilot = usePresenterApi();
  const names = useMemo(() => rows.filter((row) => row.source === "planning-center").map((row) => row.title), [rows]);
  const lookup = useTitleLookup(names, linkReady);
  const blockOf = useCallback((row: AddSongsRow): RowBlock | null => {
    if (row.source === "playback") return row.unnamed ? "unnamed" : null;
    const known = lookup.stateOf(row.title);
    return known === "missing" || known === "several" ? known : null;
  }, [lookup]);
  const choices = useMemo(() => rows.filter((row) => !blockOf(row)), [rows, blockOf]);

  // The person's UNticks: a song nobody touched is ticked, so a new row (the list swapped, a song arrived) starts ticked.
  const [unticked, setUnticked] = useState<Set<string>>(() => new Set());
  const [playlists, setPlaylists] = useState<ProPresenterPlaylist[] | null>(null);
  const [playlistsError, setPlaylistsError] = useState<string | null>(null);
  const [playlistId, setPlaylistId] = useState("");
  // What the person picked in the Section box for the chosen playlist; `null` until they pick (then the playlist's default shows).
  const [pickedPlace, setPickedPlace] = useState<string | null>(null);
  const [phase, setPhase] = useState<AddSongsPhase>("choose");
  const [plan, setPlan] = useState<AddSongsPlan | null>(null);
  const [previewSignature, setPreviewSignature] = useState<string | null>(null);
  const [previewRows, setPreviewRows] = useState<Map<string, AddSongsRow>>(() => new Map());
  // The playlist and section the preview was made for: what an import that starts from it remembers.
  const previewWhere = useRef<{ playlist: string; place: string } | null>(null);
  const [gone, setGone] = useState(false);
  const [skipBlocked, setSkipBlocked] = useState(false);
  const [problem, setProblem] = useState<AddSongsProblem | null>(null);
  const [job, setJob] = useState<AddSongsJob | null>(null);
  const [jobId, setJobId] = useState<string | null>(null);
  const [lostContact, setLostContact] = useState(false);
  // The file the person picked for a song that has more than one, by row: kept here while the section is open, and in this browser by the song's MultiTracks number.
  const picks = useRef(new Map<string, string>());
  // The way out chosen for a song with no usable file (Continue), by the preview's name for the song; sent with every preview until a fresh run.
  const fallbacks = useRef(new Map<string, AddSongsFallbackRequest>());
  // The songs the person skipped from a result row (by the preview's name for the song): left out of every later apply, and said so in the result.
  const [skippedRefs, setSkippedRefs] = useState<ReadonlySet<string>>(() => new Set());
  // The pick being asked about (its button shows the loading sweep), the row whose card just changed, and what a screen reader hears for it.
  const [picking, setPicking] = useState<{ row: string; file: string } | null>(null);
  const [pickedRow, setPickedRow] = useState<string | null>(null);
  const [pickNote, setPickNote] = useState<string | null>(null);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);

  const picked = useMemo(() => choices.filter((row) => !unticked.has(row.id)), [choices, unticked]);
  const selected = useMemo(() => new Set(picked.map((row) => row.id)), [picked]);
  const fromPlayback = rows.some((row) => row.source === "playback");
  const playlist = playlists?.find((candidate) => candidate.id === playlistId) ?? null;
  // The section the box shows: the pick while the playlist still has that header, else the playlist's default (`defaultPlace`).
  // A playlist with no header has one place, the end. A remembered End of Playlist in a playlist that now has sections falls back to `defaultPlace` too.
  const place = useMemo(() => (pickedPlace !== null && playlist?.headers.includes(pickedPlace) ? pickedPlace : defaultPlace(playlist)), [pickedPlace, playlist]);
  const placeOk = !playlist || (hasSections(playlist) ? playlist.headers.includes(place) : place === PLACE_END);
  const signature = `${fromPlayback ? "playback" : "names"}|${picked.map((row) => row.id).join(",")}|${playlistId}|${place}`;
  const stale = plan !== null && (gone || previewSignature !== signature);
  // Two headers with this name: the engine refuses to guess which one, and so does the page (the line under the Section box says so).
  const placeTwice = place !== PLACE_END && (playlist?.headers.filter((header) => header === place).length ?? 0) > 1;

  const loadPlaylists = useCallback(async () => {
    setPlaylistsError(null);
    try {
      const answer = await stagepilot.playlists();
      if (!alive.current) return;
      setPlaylists(answer.playlists);
      const chosen = answer.playlists.find((candidate) => candidate.id === remembered().playlist_id);
      if (chosen) setPlaylistId((current) => current || chosen.id);
    } catch (cause) {
      if (alive.current) setPlaylistsError(problemOf(cause, "StagePilot could not read the playlists from ProPresenter.").message);
    }
  }, [stagepilot]);
  // The playlists are asked for only while the Presenter Link is ready (the section is not drawn otherwise).
  useEffect(() => { if (linkReady) void loadPlaylists(); }, [linkReady, loadPlaylists]);

  const toggle = useCallback((id: string) => {
    setUnticked((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id); else next.add(id);
      return next;
    });
  }, []);
  const toggleAll = useCallback((on: boolean) => setUnticked(on ? new Set() : new Set(choices.map((row) => row.id))), [choices]);

  const choosePlaylist = useCallback((id: string) => {
    setPlaylistId(id);
    setPickedPlace(null);
    remember({ playlist_id: id });
  }, []);
  // Choosing a section is not remembered: only an import is (see `start`).
  const choosePlace = useCallback((value: string) => setPickedPlace(value), []);

  // ---- what stops the button, said in words -------------------------------------------------------------------------------
  const blockedBy: string | null = !linkReady ? LINK_NOT_READY_WORDS
    : picked.length === 0 ? "Select a song"
      : !playlistId ? "Choose a playlist"
        : !placeOk ? "Choose a section"
          : placeTwice ? "Choose another section"
            : null;

  // ---- the one button -----------------------------------------------------------------------------------------------------
  /** The file the person picked for a song: this session's pick, else the one remembered in this browser for its MultiTracks number. */
  const pickedFileOf = useCallback((row: AddSongsRow): string | null => picks.current.get(row.id) ?? rememberedFile(row.contentId), []);

  /**
   * The preview of what is ticked. `null` when it could not be made (then `problem` says why). `quiet`: a preview asked for by a pick on a
   * card; nothing else on the page changes while it is made (no `previewing` phase) and a failure leaves the last preview as it was.
   */
  const makePreview = useCallback(async (quiet = false): Promise<AddSongsPlan | null> => {
    if (!quiet) { setPhase("previewing"); setPickNote(null); }
    setProblem(null);
    setGone(false);
    setJob(null);
    setJobId(null);
    const where = place === PLACE_END ? { place: "end" as const } : { after_header: place };
    // What the preview calls a song: Playback's number, or `t1`, `t2`... in the order the titles were sent.
    const refs = new Map(picked.map((row, index) => [fromPlayback ? row.ref : `t${index + 1}`, row] as const));
    // The files picked before (this session, or remembered for the song's number) go with every preview.
    const sources: Record<string, string> = {};
    for (const [ref, row] of refs) {
      const file = pickedFileOf(row);
      if (file) sources[ref] = file;
    }
    const withFiles = Object.keys(sources).length > 0 ? { sources } : {};
    const chosen = Object.fromEntries([...fallbacks.current].filter(([ref]) => refs.has(ref)));
    const withWays = fromPlayback && Object.keys(chosen).length > 0 ? { fallbacks: chosen } : {};
    const request: AddSongsPreviewRequest = fromPlayback
      ? { setlist_song_ids: picked.map((row) => Number(row.ref)), playlist_id: playlistId, ...where, ...withFiles, ...withWays }
      : { titles: picked.map((row) => row.title), playlist_id: playlistId, ...where, ...withFiles };
    try {
      const made = await stagepilot.preview(request);
      if (!alive.current) return null;
      // A pick that is no longer one of the song's files is dropped without a word: the card asks again.
      for (const song of made.songs) {
        const row = refs.get(song.ref_id);
        const file = sources[song.ref_id];
        if (row && file && song.choices.length > 0 && !song.choices.includes(file)) { picks.current.delete(row.id); forgetFile(row.contentId); }
      }
      setPlan(made);
      setPreviewSignature(signature);
      setPreviewRows(refs);
      previewWhere.current = { playlist: playlistId, place };
      setSkipBlocked(false);
      return made;
    } catch (cause) {
      if (!alive.current) return null;
      if (!quiet) { setPlan(null); setPhase("choose"); }
      setProblem(problemOf(cause, "StagePilot could not make the preview."));
      return null;
    }
  }, [fromPlayback, picked, pickedFileOf, place, playlistId, signature, stagepilot]);

  /** A file picked on a card: remembered, then the preview is asked for again with it (nothing is imported). The card turns into its real status. */
  const pickFile = useCallback(async (rowId: string, file: string) => {
    const row = rows.find((candidate) => candidate.id === rowId);
    if (!row || picking || phase !== "previewed") return;
    picks.current.set(rowId, file);
    rememberFile(row.contentId, file);
    setPicking({ row: rowId, file });
    setPickedRow(null);
    const made = await makePreview(true);
    if (!alive.current) return;
    setPicking(null);
    if (!made) return;
    setPickedRow(rowId);
    const ref = fromPlayback ? row.ref : `t${picked.findIndex((candidate) => candidate.id === rowId) + 1}`;
    const used = made.songs.find((song) => song.ref_id === ref)?.chosen_file;
    setPickNote(used ? `${row.title}: using ${fileWords(used)}` : null);
  }, [fromPlayback, makePreview, phase, picked, picking, rows]);

  /** Applies a preview that was just made; `skip` leaves out the songs it called stuck. */
  const start = useCallback(async (made: AddSongsPlan, skip: boolean) => {
    setProblem(null);
    setJob(null);
    setLostContact(false);
    setSkipBlocked(skip);
    setPhase("applying");
    try {
      // Left out by name: the songs the preview called stuck (when asked), and the songs the person skipped from a result row.
      const left = new Set<string>([...(skip ? made.songs.filter(isStuck).map((song) => song.ref_id) : []), ...made.songs.map((song) => song.ref_id).filter((ref) => skippedRefs.has(ref))]);
      const started = await stagepilot.apply(made.plan_id, [...left]);
      // The import started: this playlist's section is the one the Section box offers first next time.
      const where = previewWhere.current;
      if (where?.playlist) remember({ places: { ...remembered().places, [where.playlist]: where.place } });
      if (!alive.current) return;
      setJobId(started.job_id);
    } catch (cause) {
      if (!alive.current) return;
      const found = problemOf(cause, "StagePilot could not start.");
      setProblem(found);
      // The preview is no longer the truth (ProPresenter, the playlist or Playback changed, or it is too old): look again.
      if (found.code === "plan_changed" || found.code === "unknown_plan" || found.code === "songs_blocked") setGone(true);
      setPhase("previewed");
    }
  }, [skippedRefs, stagepilot]);

  /** The preview, then (when nothing is blocked and no song is playing) the add, in one go. */
  const runPreview = useCallback(async () => {
    if (blockedBy) return;
    const made = await makePreview();
    if (!made) return;
    if (playing || (made.not_in_setlist?.length ?? 0) > 0 || stuckReason(made, false) !== null) { setPhase("previewed"); return; }
    await start(made, false);
  }, [blockedBy, makePreview, playing, start]);

  /** The button: a fresh run. What was chosen or skipped for a song of an earlier run is forgotten. */
  const run = useCallback(async () => {
    fallbacks.current.clear();
    setSkippedRefs(new Set());
    await runPreview();
  }, [runPreview]);

  /**
   * **Continue** on a song that needs a choice: the same songs again with the way out asked for (the pre-selected default, or a song picked from
   * ProPresenter's Songs library), as a second preview and apply. The songs already in the playlist stay as they are; the playlist is saved again first.
   */
  const continueSong = useCallback(async (ref: string, how: AddSongsFallbackRequest) => {
    if (phase !== "finished") return;
    fallbacks.current.set(ref, how);
    setJob(null);
    setJobId(null);
    await runPreview();
  }, [phase, runPreview]);

  /** **Skip this song** on a result row: it is left out of every later apply and never blocks anything; the row says to add it by hand. */
  const skipSong = useCallback((ref: string) => setSkippedRefs((current) => new Set(current).add(ref)), []);
  /** **Try the import again** on a result row: the same run once more (files made before are reused); what was skipped stays skipped. */
  const retrySong = useCallback(() => { setJob(null); setJobId(null); void runPreview(); }, [runPreview]);
  /** The files of ProPresenter's Songs library (the chooser of **Pick another ProPresenter song**). */
  const songFiles = useCallback(async (): Promise<string[]> => (await stagepilot.songFiles()).files, [stagepilot]);

  /** **Skip those and import the rest**: only on a preview that stopped for blocked songs and is still true. */
  const canSkip = phase === "previewed" && plan !== null && !stale && !playing && linkReady && plan.stuck > 0 && !plan.playlist.blocked && plan.to_add > 0;
  const skipAndAdd = useCallback(() => { if (canSkip && plan) void start(plan, true); }, [canSkip, plan, start]);

  // A clean preview with songs outside Playback needs an explicit second press. Only apply the preview the person actually saw.
  const confirmOutsideSetlist = phase === "previewed" && plan !== null && !stale && !playing && !blockedBy &&
    (plan.not_in_setlist?.length ?? 0) > 0 && stuckReason(plan, false) === null;
  const confirmAndAdd = useCallback(() => { if (confirmOutsideSetlist && plan) void start(plan, false); }, [confirmOutsideSetlist, plan, start]);

  // A running job is looked at every second until it has an answer.
  useEffect(() => {
    if (phase !== "applying" || !jobId) return undefined;
    let cancelled = false;
    let timer: number | undefined;
    let misses = 0;
    const tick = async () => {
      try {
        const next = await stagepilot.job(jobId);
        if (cancelled || !alive.current) return;
        misses = 0;
        setLostContact(false);
        setJob(next);
        if (next.state !== "running") { setPhase("finished"); return; }
      } catch {
        misses += 1;
        if (!cancelled && misses >= POLL_FAILS_BEFORE_SAYING) setLostContact(true);
      }
      if (!cancelled) timer = window.setTimeout(() => void tick(), JOB_POLL_MS);
    };
    void tick();
    return () => { cancelled = true; if (timer !== undefined) window.clearTimeout(timer); };
  }, [phase, jobId, stagepilot]);

  /** Try again: a fresh preview of the same choice, applied at once when it is clean (files made before are reused, so repeating is safe). */
  const tryAgain = useCallback(() => {
    setJob(null);
    setJobId(null);
    void runPreview();
  }, [runPreview]);

  // Why the one button stopped after the preview (in words), while that preview is still true.
  const stopped = phase === "previewed" && plan && !stale ? (playing ? PLAYING_WORDS : stuckReason(plan, true)) : null;

  // ---- the sentence a screen reader hears: the newest thing the job did, then its result ----------------------------------
  const report = job?.report ?? null;
  const announcement = useMemo(() => {
    if (phase === "previewing") return IMPORTING;
    if (phase === "previewed" && plan && !stale && pickNote) return `${pickNote}. ${stopped ?? "Preview ready"}`;
    if (phase === "previewed" && plan && !stale) return stopped ? `Preview ready. ${stopped}` : `Preview ready. ${plan.to_add === 1 ? "1 song" : `${plan.to_add} songs`} would be imported.`;
    if (phase === "applying") {
      const last = job?.events[job.events.length - 1];
      if (!last) return "Importing songs\u2026";
      const title = last.song ? job?.songs.find((song) => song.ref_id === last.song)?.title ?? null : null;
      return liveText(title, last.text);
    }
    if (phase === "finished") return report ? [`${resultHeading(report).text}. ${report.message}`, guessAnnouncement(report)].filter(Boolean).join(" ") : job?.error ?? "The job stopped.";
    return "";
  }, [phase, plan, stale, stopped, job, report, pickNote]);

  return {
    rows, choices, blockOf, selected, toggle, toggleAll, selectedCount: picked.length, fromPlayback, previewRows,
    playlists, playlistsError, reloadPlaylists: loadPlaylists, playlistId, choosePlaylist, place, choosePlace, playlist, placeTwice,
    phase, plan, stale, skipBlocked, problem, blockedBy, stopped, canSkip,
    pickFile, picking, pickedRow,
    run, skipAndAdd, confirmOutsideSetlist, confirmAndAdd, tryAgain, job, report, lostContact, announcement, linkReady,
    continueSong, skipSong, retrySong, songFiles, skippedRefs,
  };
}

export type AddSongsController = ReturnType<typeof useAddSongs>;
