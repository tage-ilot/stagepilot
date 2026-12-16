// The ProPresenter Link's shapes. Everything the backend generates (ts-rs) is imported from `generated/ts`, never written out
// again here. The two routes that answer with a plain JSON envelope the server crate does not generate a type for (the playlist
// list and the job) are composed below from generated pieces; they are the only hand-written shapes.
import type { AddSongsEvent } from "../../generated/ts/AddSongsEvent";
import type { AddSongsReport } from "../../generated/ts/AddSongsReport";
import type { AddSongsSongResult } from "../../generated/ts/AddSongsSongResult";
import type { AddSongsStep } from "../../generated/ts/AddSongsStep";
import type { AddSongsStepState } from "../../generated/ts/AddSongsStepState";
import type { TitleFound } from "../../generated/ts/TitleFound";

export type { AddSongsAction } from "../../generated/ts/AddSongsAction";
export type { AddSongsCheck } from "../../generated/ts/AddSongsCheck";
export type { AddSongsCheckState } from "../../generated/ts/AddSongsCheckState";
export type { AddSongsFallbackKind } from "../../generated/ts/AddSongsFallbackKind";
export type { AddSongsOffer } from "../../generated/ts/AddSongsOffer";
export type { AddSongsPreflight } from "../../generated/ts/AddSongsPreflight";
export type { AddSongsChosenBy } from "../../generated/ts/AddSongsChosenBy";
export type { AddSongsEvent } from "../../generated/ts/AddSongsEvent";
export type { AddSongsGuess } from "../../generated/ts/AddSongsGuess";
export type { AddSongsMapping } from "../../generated/ts/AddSongsMapping";
export type { AddSongsOutcome } from "../../generated/ts/AddSongsOutcome";
export type { AddSongsPlan } from "../../generated/ts/AddSongsPlan";
export type { AddSongsPlaylist } from "../../generated/ts/AddSongsPlaylist";
export type { AddSongsReport } from "../../generated/ts/AddSongsReport";
export type { AddSongsSong } from "../../generated/ts/AddSongsSong";
export type { AddSongsSongResult } from "../../generated/ts/AddSongsSongResult";
export type { AddSongsSongStatus } from "../../generated/ts/AddSongsSongStatus";
export type { AddSongsStep } from "../../generated/ts/AddSongsStep";
export type { AddSongsStepState } from "../../generated/ts/AddSongsStepState";
export type { AddSongsTemplateResult } from "../../generated/ts/AddSongsTemplateResult";
export type { LinkMode } from "../../generated/ts/LinkMode";
export type { TitleFound } from "../../generated/ts/TitleFound";
export type { LinkState } from "../../generated/ts/LinkState";
export type { AccessReport } from "../../generated/ts/AccessReport";
export type { AccessState } from "../../generated/ts/AccessState";
export type { LinkStatus } from "../../generated/ts/LinkStatus";
export type { CompanionState } from "../../generated/ts/CompanionState";
export type { CompanionStatus } from "../../generated/ts/CompanionStatus";

/** One playlist of `GET /api/v1/propresenter-link/playlists`: folders are flattened (`folder` names the one it is in), `headers` are its header items in order. */
export interface ProPresenterPlaylist {
  id: string;
  name: string;
  folder: string | null;
  headers: string[];
}

/** Where in the playlist the songs go: after the section under a header (by name), or at the end. */
export type AddSongsPlace = { after_header: string } | { place: "end" };

/**
 * The body of `POST add-songs/preview`: the songs are named by Playback's setlist ids (or, when it has none, by MultiTracks numbers), or
 * by their titles alone when there is no Playback data (each is then added AS IT IS from ProPresenter's Songs library: never imported,
 * never copied). The songs of a titles preview are called `t1`, `t2`... in the order sent.
 */
export type AddSongsPreviewRequest = (
  | { setlist_song_ids: number[] }
  | { content_ids: number[] }
  | { titles: string[] }
) & { playlist_id: string } & AddSongsPlace & {
  /** The file the person picked for a song that has more than one, by the song's `ref_id`, written as the song's `choices` lists it (`Songs / Firm Foundation.pro`). */
  sources?: Record<string, string>;
  /** The way out chosen for a song that has no usable file, by the song's `ref_id` (Continue). */
  fallbacks?: Record<string, AddSongsFallbackRequest>;
};

/**
 * What a person chose for a song that has no usable file in ProPresenter (the song's `ref_id` to the way out): the pre-selected default
 * (`same_title`) or another song of ProPresenter's Songs library (`pick`, written as `AddSongsSong.choices` lists a file).
 * The backend only reads it for a song whose MultiTracks number no file has: a song that has a file is never changed by it.
 */
export type AddSongsFallbackRequest = { kind: "same_title" } | { kind: "pick"; file: string };

/** `GET add-songs/songs`: the files of ProPresenter's Songs library, as `Songs / Firm Foundation.pro`. */
export interface AddSongsSongFiles { files: string[] }

/** `POST add-songs/titles`: which of the titles ProPresenter's Songs library has, in the order asked. */
export interface AddSongsTitlesAnswer {
  titles: { title: string; state: TitleFound }[];
}

/** What `POST add-songs/apply` answers (202). */
export interface AddSongsStarted {
  job_id: string;
  plan_id: string;
  state: "running";
}

/** One step of a job as the route sums it up: the latest word for the step, and its side notes. */
export interface AddSongsJobStep {
  step: AddSongsStep;
  state: AddSongsStepState;
  text: string;
  notes: string[];
  /** Milliseconds from the job's start to the step's first word, and how long the step took (BUILD-23A). */
  started_ms?: number;
  took_ms?: number;
}

export interface AddSongsJobSong {
  ref_id: string;
  title: string;
  steps: AddSongsJobStep[];
  /** Filled when the job has finished. */
  result: AddSongsSongResult | null;
}

/** `GET add-songs/jobs/<id>`. `report` arrives with `state: "done"`; `error` with `state: "failed"` (the job stopped without an answer). */
export interface AddSongsJob {
  id: string;
  plan_id: string;
  state: "running" | "done" | "failed";
  started_at: string;
  steps: AddSongsJobStep[];
  songs: AddSongsJobSong[];
  events: AddSongsEvent[];
  report: AddSongsReport | null;
  error: string | null;
}
