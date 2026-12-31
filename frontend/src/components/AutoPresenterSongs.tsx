import type { FollowSummary } from "../../../generated/ts/FollowSummary";
import type { FollowLock, FollowSong } from "../presenterFollow";
import { followSummaryWords, hasFix, songChipWords, templateFix } from "../presenterFollow";
import type { AddSongsRow } from "./addSongsSongs";
import { NO_PLAN_SONGS, NOT_AUTHORISED_WORDS, unpairedSentence } from "./addSongsWording";
import { CoverSlot } from "./CoverSlot";
import { librarySongCover } from "./playbackLibrary";
import { ActionButton } from "./sections";
import { StatusChip } from "./StatusChips";
import { cx } from "./ui/cx";

/** The chip a row shows while it waits for the first answer of the follower. */
const CHECKING = { word: "Checking\u2026", mark: "\u2026", tone: "idle" } as const;

/** What the rows need for **Reimport song**: whether something is asked now, why the last press was refused, and the press. */
export interface SongReimport { busy: boolean; error: { song: string; text: string } | null; start: (song: string) => void }

/** **Reimport song** under a song's chip while the backend offers it, and how it goes or ended. */
function Reimport({ song, reimport }: { song: FollowSong; reimport: SongReimport }) {
  const { offered = false, running = false, text = null } = song.reimport ?? {};
  const said = (offered && reimport.error?.song === song.key ? reimport.error.text : null) ?? text;
  return (
    <>
      {offered && <ActionButton disabled={reimport.busy} label="Reimport song" onClick={() => reimport.start(song.key)} title={`Gets \u201C${song.title}\u201D from MultiTracks once more to learn how Playback counts its slides. Your song stays as it is.`} tone="presentation" />}
      {/* Always there, so that a change in it is read out. */}
      <span className="block min-w-0 break-words text-sm text-ink empty:hidden" data-testid="follow-song-reimport" role="status">{said && running ? `${said}\u2026` : said}</span>
    </>
  );
}

/** One readiness chip (a mark and words) per song. The reason is shown once above the rows while the section is locked. */
function SongRow({ row, song, locked, reimport }: { row: AddSongsRow; song: FollowSong | undefined; locked: boolean; reimport?: SongReimport }) {
  const fix = !locked && song && hasFix(song);
  return (
    <li className={cx("grid min-w-0 gap-x-3 gap-y-1.5 rounded-ds-lg border border-edge-medium bg-surface-panel p-2.5 text-sm", locked ? "opacity-60" : "sm:grid-cols-[minmax(0,14rem)_minmax(0,1fr)]")} data-code={locked ? undefined : song?.code} data-testid="auto-presenter-song">
      <span className="flex min-w-0 items-center gap-2">
        <CoverSlot src={librarySongCover(row.song)} />
        <span className="block min-w-0 truncate font-semibold text-ink" title={row.title}>{row.title}</span>
      </span>
      {!locked && (
        <span className="flex min-w-0 flex-col items-start gap-1">
          <span className="flex min-w-0 max-w-full flex-wrap items-center gap-1.5">
            {song ? <StatusChip {...songChipWords(song)} testId="follow-song-chip" title={song.advice ? `${song.text}. ${song.advice}` : song.text} wrap /> : <StatusChip {...CHECKING} testId="follow-song-chip" />}
          </span>
          {song && fix && <span className="block text-sm text-ink" data-testid="follow-song-fix">{templateFix(song)}</span>}
          {song && reimport && <Reimport reimport={reimport} song={song} />}
          {song?.not_authorised && (
            <span className="flex min-w-0 max-w-full flex-wrap items-start gap-1.5" data-testid="follow-song-not-authorised">
              <span className="min-w-0 break-words text-sm text-warning-text"><span aria-hidden="true">! </span>{NOT_AUTHORISED_WORDS}</span>
            </span>
          )}
        </span>
      )}
    </li>
  );
}

/** The Auto-Presenter's plan songs, in the backend's words (docs/propresenter.md). */
export function AutoPresenterSongs({ rows, follow, lock, summary, headingId, unpaired = [], reimport }: { rows: readonly AddSongsRow[]; follow: ReadonlyMap<string, FollowSong>; lock: FollowLock | null; summary?: FollowSummary; headingId: string; unpaired?: readonly string[]; reimport?: SongReimport }) {
  const count = followSummaryWords(summary);
  return (
    <section aria-labelledby={headingId} className="space-y-2" data-testid="auto-presenter-songs">
      <h4 className="sr-only" id={headingId}>Songs</h4>
      {count && <p className="text-sm text-ink-muted" data-testid="auto-presenter-song-summary">{count}</p>}
      {rows.length === 0 && !summary?.total && <p className="text-sm text-ink-muted" data-testid="auto-presenter-empty">{NO_PLAN_SONGS}</p>}
      {rows.length > 0 && (
        <ul aria-labelledby={headingId} className="grid min-w-0 gap-2">
          {rows.map((row) => <SongRow key={row.id} locked={lock !== null} reimport={reimport} row={row} song={follow.get(row.id)} />)}
        </ul>
      )}
      {lock === null && unpaired.length > 0 && <p className="text-sm text-ink-muted" data-testid="auto-presenter-unpaired">{unpairedSentence(unpaired)}</p>}
    </section>
  );
}
