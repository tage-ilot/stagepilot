// Following Playback with the song's lyrics in ProPresenter: the shapes of `GET /api/v1/propresenter-follow/status` and the words of the
// screen. The backend (docs/propresenter.md, "Following Playback") decides everything; this file only says it in the operator's words.
import type { FollowSummary } from "../../generated/ts/FollowSummary";
import type { ReimportStatus } from "../../generated/ts/ReimportStatus";
import type { TriggerRecord } from "../../generated/ts/TriggerRecord";
import type { StatusWords } from "./components/addSongsStatus";

/** What the follower is doing (`state` of the status). */
export type FollowState = "off" | "idle" | "ready" | "following" | "held" | "paused" | "not_followed";

/** The verdict code of one plan song (`songs[].code`). */
export type FollowCode =
  | "cues" | "cues_aligned" | "cues_by_lines" | "cues_by_section" | "cues_by_key" | "cues_skipping" | "cues_repaired" | "no_cues" | "too_few_cues" | "cues_do_not_match" | "cues_unusable" | "arrangement_changed" | "old_copy_open" | "not_in_playlist" | "no_active_playlist" | "link_not_ready" | "switch_off"
  | "not_in_playback" | "sections_changed" | "no_sections" | "library_not_ready"
  | "not_shown" | "not_opened" | "not_authorized" | "licence_question";

export interface FollowSong {
  /** The plan song's key (the Playback library plan's key, or the Planning Center id while Playback has not given the songs). */
  key: string;
  title: string;
  following: "cues" | null;
  code: FollowCode;
  /** The words of the chip, as the backend says them (docs/propresenter.md lists them). */
  text: string;
  /** A second sentence that says what to do, when there is something to do naming the Lyrics Bus template that fits the file. */
  advice: string | null;
  /** The usual lines of text on a slide of the song's file (null until the file has been read, or when no slide has text). */
  lines_per_slide: number | null;
  /** Playback's own lines per slide (its Lyrics Bus template: 1, 2 or 4) as its cues say; null while it has none or they do not say. */
  playback_lines: number | null;
  /** ProPresenter answers 403 for the song's file: MultiTracks has not authorised it, so ProPresenter may refuse to show it. A warning chip; the song is still followed. */
  not_authorised?: boolean;
  /** The Playback Lyrics Bus template that fits the file (`ProPresenter 2 Line Template`), when the file's lines per slide is 1, 2 or 4. */
  template: string | null;
  /** **Reimport song** as the backend offers it (another import tells how Playback counts the song), and how it goes. Left out while the switch is off. */
  reimport?: ReimportStatus;
}

export type LyricLines = 0 | 1 | 2 | 4;

export interface LyricCheck {
  lines: LyricLines;
  legacy_import_only: boolean;
  running: boolean;
  message: string;
  songs: { id: number; title: string; state: "set" | "waiting" | "own_cues" | "not_offered" | "update_helper" | "failed"; text: string }[];
}

export interface FollowStatus {
  lyric_lines?: LyricCheck;
  enabled: boolean;
  offset_ms: number;
  state: FollowState;
  message: string;
  song: { key: string; title: string | null } | null;
  section: { index: number; name: string } | null;
  /** ProPresenter's number of the slide StagePilot last showed (0 is its first slide, the Count Off). */
  slide: number | null;
  hold_reason: string | null;
  can_try_again: boolean;
  songs: FollowSong[];
  summary: FollowSummary;
  /** The last 20 triggers, oldest first: how late each was against its cue, how long ProPresenter took to answer and when the status poll first saw the slide (all in milliseconds). For the rig; the window does not show it. */
  recent_triggers: TriggerRecord[];
}

/** The range the backend accepts for the timing offset. */
export const OFFSET_MIN_MS = -2000;
export const OFFSET_MAX_MS = 2000;

/** The name of the feature, the label of its master switch and the title of its section. */
export const FOLLOW_LABEL = "Auto-Presenter";
export const FOLLOW_OFF = "Off";
/** Where this browser remembers whether the Auto-Presenter section is open. */
export const AUTO_PRESENTER_OPEN_KEY = "stagepilot.presentation.auto-presenter-open";

/** The mark of a line with nothing to follow now (off, ready, idle, needs a link): a hollow circle, never a lone dash that reads like a typo. */
export const MARK_IDLE = "\u25CB";

/**
 * Playback's Library Link: answering with current data, answering with an old copy, not connected at all, or waiting for someone to
 * allow the keychain prompt (the helper's own state `needs_key`, seen right after an install; it clears itself on Allow).
 */
export type LibraryLinkState = "ready" | "stale" | "missing" | "needs_key";
export const libraryLinkState = (status: { active: boolean; stale: boolean; helper?: { state: string } } | null | undefined): LibraryLinkState => (!status?.active ? (status?.helper?.state === "needs_key" ? "needs_key" : "missing") : status.stale ? "stale" : "ready");

/**
 * Why the Auto-Presenter cannot be used now: which link it needs (`need`, said after "Needs" or "Waiting for") and where to set it up
 * (`where`). The reason is said ONCE; the song rows show only their titles while it holds.
 */
export interface FollowLock { need: string; where: string }

const LINK_WHERE = "Set it up in Configuration \u2192 Presentation (Presenter Link setup).";
const LIBRARY_WHERE = "Set it up in Configuration \u2192 Playback (Library Link setup).";

/**
 * Whether the Auto-Presenter is locked, and why in ONE plain reason: it needs the Presenter Link AND Playback's Library Link, the
 * latter with current data. Nothing is read without the Presenter Link, so its chip comes first when both are missing.
 */
export function followLock(linkReady: boolean, library: LibraryLinkState): FollowLock | null {
  if (!linkReady && library !== "ready") return { need: "the Presenter Link and the Playback Library Link", where: "Set up the Presenter Link in Configuration \u2192 Presentation and the Library Link in Configuration \u2192 Playback." };
  if (!linkReady) return { need: "the Presenter Link", where: LINK_WHERE };
  if (library === "stale") return { need: "current data from the Playback Library Link", where: "It has not answered lately: check it in Configuration \u2192 Playback (Library Link setup)." };
  // Right after an install the cause is the pending keychain prompt, not a missing setup: the helper says it does not know this StagePilot yet.
  if (library === "needs_key") return { need: "the Playback Library Link", where: "Allow the keychain prompt on the StagePilot computer (the Library Link does not know this StagePilot yet). If there is none, run the setup command again in Configuration \u2192 Playback (Library Link setup)." };
  if (library === "missing") return { need: "the Playback Library Link", where: LIBRARY_WHERE };
  return null;
}

/** The locked section's one line, the same in its header and inside it: `Needs the Playback Library Link`, or `Waiting for ...` when the switch was already saved as on. */
export const lockWords = (lock: FollowLock, enabled: boolean): string => `${enabled ? "Waiting for" : "Needs"} ${lock.need}`;

export type LineTone = "success" | "idle" | "warning" | "danger" | "info";
export interface FollowLine { text: string; mark: string; tone: LineTone; state: FollowState | "waiting" | "error" }

/** The first sentence of a line, without the reason in brackets: what the folded header of the section has room for. */
export const shortLine = (text: string): string => text.split(/ \(|\. /)[0]!.replace(/\.$/, "");

/** The plan-wide verdict is already counted by the backend. No readiness calculation in the card. */
export const followSummaryWords = (summary: FollowSummary | undefined): string | null => !summary?.total ? null : summary.followable === 0
  ? "Auto-Presenter cannot follow any of these songs yet."
  : `Auto-Presenter will follow ${summary.followable} of ${summary.total} songs.`;

/** The one status line. A section's own name (a blank first group is Playback's Count Off); the slide counted the way ProPresenter's window counts (from 1). */
export function followLine(status: FollowStatus | null, enabled: boolean, error: string | null): FollowLine {
  if (!enabled) return { text: FOLLOW_OFF, mark: MARK_IDLE, tone: "idle", state: "off" };
  if (!status) return error
    ? { text: error, mark: "!", tone: "warning", state: "error" }
    : { text: "Checking\u2026", mark: "\u2026", tone: "idle", state: "waiting" };
  const song = status.song?.title?.trim() ?? "";
  const firstUnavailable = status.summary?.followable === 0 && status.summary.not_available[0];
  if ((status.state === "ready" || status.state === "idle") && firstUnavailable) {
    return { text: firstUnavailable.text, mark: "!", tone: "warning", state: "not_followed" };
  }
  switch (status.state) {
    case "off":
      // The switch was just turned on and the follower has not answered yet.
      return { text: "Turning on\u2026", mark: "\u2026", tone: "idle", state: "waiting" };
    case "following": {
      const section = status.section ? (status.section.name.trim() || "Count Off") : song;
      const slide = status.slide !== null ? `, slide ${status.slide + 1}` : "";
      return { text: `Following: ${section || "Playback"}${slide}`, mark: "\u2713", tone: "success", state: "following" };
    }
    case "ready":
      // A song that was shown and is now stopped or paused is not being followed: say so (never "Following").
      return { text: song && status.slide === null ? `Ready: ${song} starts when Playback plays it` : "Ready: waiting for Playback to play the song", mark: MARK_IDLE, tone: "idle", state: "ready" };
    case "held":
      return { text: status.hold_reason || status.message, mark: "!", tone: "warning", state: "held" };
    case "paused":
      return { text: status.message, mark: "!", tone: "danger", state: "paused" };
    case "not_followed":
      return { text: status.message.startsWith("Not available: ") ? status.message : `Not following: ${status.message}`, mark: "!", tone: "warning", state: "not_followed" };
    case "idle":
      return { text: status.message || "Nothing to follow", mark: MARK_IDLE, tone: "idle", state: "idle" };
    default:
      return { text: status.message || FOLLOW_OFF, mark: MARK_IDLE, tone: "idle", state: "idle" };
  }
}

/** The mark and tone of a song's chip, by what the verdict means. The words are the backend's (`text`); the mark carries the state next to them, never colour alone. */
const not_available = { mark: "!", tone: "warning" } as const;
const CHIP: Record<FollowCode, Omit<StatusWords, "word">> = {
  cues: { mark: "\u2713", tone: "success" },
  // Followed by cues, but the file has slides Playback does not number: the first slide is worth a look.
  cues_aligned: { mark: "!", tone: "warning" },
  // Followed by cues that count another number of lines per slide than the file does (`Aligned by lines (Playback 2 per slide, the file 1 per slide)`): a Check, never a block.
  cues_by_lines: { mark: "!", tone: "warning" },
  // Followed by cues whose count per section is not the file's (a real 4 Line series): each section is spread over its slides. Also a Check, never a block.
  cues_by_section: { mark: "!", tone: "warning" },
  // Followed by what another import of the song told; lines that share a cue are timed by their words. Check once in rehearsal.
  cues_by_key: { mark: "!", tone: "warning" },
  // Followed by cues, but a few cues are for a section the arrangement cut (an Intro group): those are skipped and counted. A Check.
  cues_skipping: { mark: "!", tone: "warning" },
  // Followed by cues made while the song was not loaded in Playback: their times were mapped through the arrangement's cuts (and cues of a cut section may be skipped). A Check.
  cues_repaired: { mark: "!", tone: "warning" },
  no_cues: not_available,
  too_few_cues: not_available,
  cues_do_not_match: not_available,
  cues_unusable: not_available,
  arrangement_changed: { mark: "!", tone: "danger" },
  old_copy_open: { mark: "!", tone: "danger" },
  not_in_playlist: { mark: "!", tone: "warning" },
  no_active_playlist: { mark: "!", tone: "warning" },
  link_not_ready: { mark: "\u2212", tone: "idle" },
  library_not_ready: { mark: "\u2212", tone: "idle" },
  switch_off: { mark: "\u2212", tone: "idle" },
  not_in_playback: { mark: "!", tone: "warning" },
  sections_changed: { mark: "!", tone: "warning" },
  no_sections: { mark: "?", tone: "idle" },
  // ProPresenter answered 403 to the song's item trigger after every try: the chip names the song, the hover text says what to do (click it once in the playlist, or restart ProPresenter).
  not_shown: { mark: "!", tone: "danger" },
  not_opened: { mark: "!", tone: "danger" },
  not_authorized: { mark: "!", tone: "danger" },
  licence_question: { mark: "!", tone: "danger" },
};

export function songChipWords(song: Pick<FollowSong, "code" | "text">): StatusWords {
  const look = CHIP[song.code] ?? { mark: "?", tone: "idle" as const };
  return { word: song.text, ...look };
}

/** Keep the existing template walkthrough for the cue alignment checks; unavailable songs use the backend's advice. */
export function templateFix(song: Pick<FollowSong, "template" | "following" | "advice">): string {
  if (!song.following) return song.advice ?? "";
  return `In Playback: Edit, the \u201C...\u201D on the song, MIDI OUT, Lyrics Bus, ${song.template ?? "a ProPresenter Line Template that matches the file"}, Update.`;
}

export const hasFix = (song: Pick<FollowSong, "following" | "code" | "advice">): boolean => Boolean(song.advice) && (!song.following || song.code === "cues_by_lines" || song.code === "cues_by_section");
