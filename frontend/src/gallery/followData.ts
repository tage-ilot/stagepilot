// Made-up data for the follow-Playback states of the section gallery: no real computer, song or ProPresenter. The controller answers from
// here and keeps the switch in memory, so pressing it in the gallery changes the state the way the real one would.
import { useState } from "react";

import type { PresenterFollowController } from "../hooks/usePresenterFollow";
import type { FollowSong, FollowStatus, LyricLines } from "../presenterFollow";

const TITLES = ["Holy Forever", "Battle Belongs", "Gratitude", "Firm Foundation"] as const;
const CUES_OFF: FollowSong["code"] = "switch_off";

type Verdict = Partial<FollowSong> & Pick<FollowSong, "code" | "text">;
/** The four songs of Playback's set (keys `k1` to `k4`, as the library plan names them), each with its verdict. */
const songs = (...verdicts: Verdict[]): FollowSong[] => TITLES.map((title, i) => ({
  key: `k${i + 1}`, title, following: null, advice: null, lines_per_slide: null, playback_lines: null, template: null, ...verdicts[Math.min(i, verdicts.length - 1)]!,
}));

const CUES: Verdict = { code: "cues", text: "Following by Playback cues", following: "cues" };
const NO_CUES: Verdict = { code: "no_cues", text: "Not available: Playback has no lyric cues for this song", following: null, advice: "In Playback open the song, Lyrics Bus, and choose a ProPresenter 1 Line Template. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.", lines_per_slide: 1, template: "ProPresenter 1 Line Template" };
/** A song file with two lines of text per slide: the recommended template is the 2 Line one. */
const NO_CUES_TWO: Verdict = { ...NO_CUES, advice: "In Playback open the song, Lyrics Bus, and choose the ProPresenter 2 Line Template. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.", lines_per_slide: 2, template: "ProPresenter 2 Line Template" };
/** A song file with three lines per slide: Playback has no such template, so the fix says to pick the one that matches the file. */
const NO_CUES_ODD: Verdict = { ...NO_CUES, advice: "In Playback open the song, Lyrics Bus, and choose a ProPresenter Line Template that matches the file. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.", lines_per_slide: 3, template: null };
const MISMATCH: Verdict = { code: "cues_do_not_match", text: "Not available: the cues do not match the file (cues go to slide 30, file has 54 cues)", following: null, advice: "In Playback choose the ProPresenter 2 Line Template for this song", lines_per_slide: 2, template: "ProPresenter 2 Line Template" };
const ALIGNED: Verdict = { code: "cues_aligned", text: "Following by Playback cues, aligned with extra slides (check the first slide of Verse 1)", following: "cues" };
/** The cues were made while the song was not loaded in Playback (the original recording's clock): the times were repaired and the one cue of a cut section skipped. */
const REPAIRED: Verdict = { code: "cues_repaired", text: "Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired; 1 cue of a cut section skipped)", following: "cues" };
/** A cut Intro's cues are skipped; the clock was right. */
const SKIPPING: Verdict = { code: "cues_skipping", text: "Following by Playback cues (4 cues of a cut section skipped)", following: "cues" };
/** Playback counts 2 lines per slide, the file 1: followed by lines, a Check with the tip to match the template. */
const BY_LINES: Verdict = { code: "cues_by_lines", text: "Aligned by lines (Playback 2 per slide, the file 1 per slide)", following: "cues", advice: "Matching the template is still best: in Playback choose a ProPresenter 1 Line Template for this song", lines_per_slide: 1, playback_lines: 2, template: "ProPresenter 1 Line Template" };
/** MultiTracks has not authorised the file: ProPresenter answers 403. A warning on the row; the song is still followed by cues. */
const NOT_AUTHORISED: Verdict = { ...CUES, not_authorised: true };
/** Cues that count two lines per slide in a file with one (AG-40): another import tells which lines share a number. */
const COUNTS_OTHERWISE: Verdict = { ...MISMATCH, text: "Not available: the cues do not match the file (cues go to slide 27, file has 45 cues)", advice: "In Playback choose the ProPresenter 1 Line Template for this song", lines_per_slide: 1, template: "ProPresenter 1 Line Template" };
const REIMPORT: Verdict = { ...COUNTS_OTHERWISE, reimport: { offered: true, running: false, text: null } };
const REIMPORTING: Verdict = { ...COUNTS_OTHERWISE, reimport: { offered: false, running: true, text: "Getting the song from MultiTracks" } };
const REIMPORTED: Verdict = { code: "cues_by_key", text: "Following by Playback cues; some lines are timed by their words, check them once in rehearsal", following: "cues", reimport: { offered: false, running: false, text: "\u201CGratitude (StagePilot key, 2 lines)\u201D is now in ProPresenter\u2019s Songs library. StagePilot does not need it any more, so you can delete it." } };
const NO_VERSION: Verdict = { ...COUNTS_OTHERWISE, reimport: { offered: false, running: false, text: "MultiTracks\u2019 versions of this song do not fit Playback\u2019s cues either. The song stays as it is. \u201CFirm Foundation (StagePilot key, 2 lines)\u201D is now in ProPresenter\u2019s Songs library. StagePilot does not need it any more, so you can delete it." } };
const CHANGED: Verdict = { code: "arrangement_changed", text: "Arrangement was changed in ProPresenter" };
const NOT_IN_LIST: Verdict = { code: "not_in_playlist", text: "Not in the ProPresenter playlist" };
const SWITCH_OFF: Verdict = { code: CUES_OFF, text: "Switch is off" };
const LINK_GONE: Verdict = { code: "link_not_ready", text: "ProPresenter Link not ready" };
const LIBRARY_GONE: Verdict = { code: "library_not_ready", text: "Playback's Library Link not ready" };

const status = (over: Partial<FollowStatus>): FollowStatus => {
  const rows = over.songs ?? songs(CUES);
  const not_available = rows.filter((song) => !song.following).map(({ key, title, code, text, advice }) => ({ key, title, code, text, advice }));
  return {
  enabled: true, offset_ms: 0, state: "idle", message: "Nothing to follow", song: null, section: null, slide: null, hold_reason: null, can_try_again: false, recent_triggers: [], songs: rows, summary: { total: rows.length, followable: rows.length - not_available.length, not_available }, ...over,
  };
};
const playing = { song: { key: "k1", title: "Holy Forever" }, section: { index: 3, name: "Chorus" } };

export const FOLLOW_STATUS = {
  off: status({ enabled: false, state: "off", message: "Switch is off", songs: songs(SWITCH_OFF) }),
  following: status({ ...playing, state: "following", message: "Following by Playback cues", slide: 2, songs: songs(CUES, CUES, CUES, NO_CUES) }),
  held: status({ ...playing, state: "held", message: "Paused: someone changed the slide in ProPresenter", hold_reason: "Paused: someone changed the slide in ProPresenter", slide: 2, songs: songs(CUES, CUES, CUES, NO_CUES) }),
  paused: status({
    state: "paused", can_try_again: true, song: playing.song, slide: 6,
    message: "Paused: ProPresenter did not take 5 slide changes in a row (ProPresenter did not answer). Following starts again with the next song, or press Try again.",
    songs: songs(CUES, CUES, CUES, NO_CUES),
  }),
  noCues: status({ state: "ready", message: "Nothing to follow", songs: songs(NO_CUES, NO_CUES_TWO, CUES, NO_CUES_ODD) }),
  notAuthorised: status({ ...playing, state: "following", message: "Following by Playback cues", slide: 2, songs: songs(CUES, NOT_AUTHORISED, CUES, NO_CUES) }),
  aligned: status({ ...playing, state: "following", message: "Following by Playback cues", slide: 2, songs: songs(CUES, ALIGNED, BY_LINES, CUES) }),
  repaired: status({ ...playing, state: "following", message: "Following by Playback cues", slide: 2, songs: songs(CUES, SKIPPING, REPAIRED, CUES) }),
  mismatch: status({ state: "idle", songs: songs(MISMATCH, CHANGED, NOT_IN_LIST, CUES) }),
  reimport: status({ state: "ready", songs: songs(REIMPORT, REIMPORTING, REIMPORTED, NO_VERSION) }),
  notFollowed: status({ state: "not_followed", message: "Arrangement was changed in ProPresenter", song: { key: "k2", title: "Battle Belongs" }, songs: songs(CUES, CHANGED, CUES, NO_CUES) }),
  linkGone: status({ enabled: false, state: "off", message: "Switch is off", songs: songs(LINK_GONE) }),
  libraryGone: status({ enabled: false, state: "off", message: "Switch is off", songs: songs(LIBRARY_GONE) }),
};

/** What the gallery's follower does: it starts as `start` says; the switch swaps between `on` and `off` and nothing else is asked. */
export function useMadeUpFollow({ on, off = FOLLOW_STATUS.off, enabled, offsetMs = 0, error = null }: { on: FollowStatus; off?: FollowStatus; enabled: boolean; offsetMs?: number; error?: string | null }): PresenterFollowController {
  const [isOn, setOn] = useState(enabled);
  const [offset, setOffsetMs] = useState(offsetMs);
  const [lines, setLines] = useState<LyricLines>(on.lyric_lines?.lines ?? 0);
  const now = isOn ? on : off;
  return {
    status: { ...now, enabled: isOn, offset_ms: offset }, error, enabled: isOn, offsetMs: offset, pending: null,
    lyricLines: lines, legacyImportOnly: false, lyricError: null, reimportError: null,
    setLyricLines: async (next) => { setLines(next); return true; }, checkLyrics: () => undefined,
    setEnabled: async (next) => { setOn(next); return true; },
    setOffset: async (ms) => { setOffsetMs(ms); return true; },
    tryAgain: () => undefined, reimport: () => undefined,
  };
}
