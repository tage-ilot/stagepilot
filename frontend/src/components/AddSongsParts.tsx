import { Fragment, type ReactNode } from "react";

import type { AddSongsController } from "../hooks/useAddSongs";
import type { PresenterFollowController } from "../hooks/usePresenterFollow";
import { hasSections, PLACE_END } from "../hooks/useAddSongs";
import type { AddSongsPlan } from "../propresenterLink";
import { placeHeading, songStatus, summaryParts } from "./addSongsStatus";
import { autoPresenterWords, END_OF_PLAYLIST, isStuck, neighbours, playlistLabel, PREFLIGHT_GOES_ON, PREFLIGHT_STATE, PREFLIGHT_TITLE, PREFLIGHT_TITLES, STALE_WORDS, templateFixWords, twoHeadersLine } from "./addSongsWording";
import { StatusChip, StatusRow } from "./StatusChips";
import { ActionButton, ActionRow, ReasonPill, SectionNotice, SettingsSection } from "./sections";
import { Field } from "./ui/Field";
import { Select } from "./ui/Select";
import type { LyricLines } from "../presenterFollow";
import { LyricLineApproval } from "./LyricLineApproval";
import { cx } from "./ui/cx";

export { GuessNote, Progress, Result } from "./AddSongsJobParts";

export const linkButton = "min-h-ds-touch-target touch-manipulation text-integration-presentation-text underline transition-colors duration-[140ms] motion-reduce:transition-none can-hover:text-integration-presentation";

// ---- 1. the playlist and the section (the songs list is `PresenterSongList`) -----------------------------------------------------

/**
 * The Section box: the playlist's section (header) names in the playlist's order; End of Playlist only for a playlist with no header (then
 * it is the one option). A section is every item after its header up to the next header; the songs go at the END of the chosen section
 * (right before the next header, or at the end of the playlist for the last one, which is why the last section is the default when no section has a usual song name).
 * Two headers with the same name are both listed; choosing that name shows the engine's line under the box.
 */
export function PlaylistPicker({ add, title }: { add: AddSongsController; title?: string }) {
  const { playlists, playlistsError, playlistId, playlist, place, placeTwice } = add;
  const busy = add.phase === "previewing" || add.phase === "applying";
  return (
    <>
      <SettingsSection aria-label={title ? undefined : "Where the songs go"} busy={busy} columns="pair" testId="add-songs-where" title={title}>
        <Field label="Playlist">
          <Select disabled={!playlists} loading={!playlists && !playlistsError && add.linkReady} loadingLabel={"Loading playlists\u2026"} onChange={(event) => add.choosePlaylist(event.target.value)} placeholder={"Choose a playlist\u2026"} value={playlistId}>
            {playlists?.map((candidate) => <option key={candidate.id} value={candidate.id}>{playlistLabel(candidate)}</option>)}
          </Select>
        </Field>
        <Field label="Section">
          <Select disabled={!playlist} onChange={(event) => add.choosePlace(event.target.value)} placeholder={playlist ? undefined : "\u2014"} value={playlist ? place : ""}>
            {playlist && (hasSections(playlist)
              ? playlist.headers.map((header, index) => <option key={`${index}-${header}`} value={header}>{header}</option>)
              : <option value={PLACE_END}>{END_OF_PLAYLIST}</option>)}
          </Select>
        </Field>
      </SettingsSection>
      {placeTwice && <SectionNotice role="alert" size="xs" testId="add-songs-two-headers" tone="warning" variant="line">{twoHeadersLine(place)}</SectionNotice>}
      {playlistsError && (
        <SectionNotice actions={<button className={linkButton} onClick={() => void add.reloadPlaylists()} type="button">Look again</button>} tone="danger">
          {playlistsError}
        </SectionNotice>
      )}
    </>
  );
}

/** The saved Playback choice and its check results. It also works when the Presenter Link cannot import. */
export function LyricLinesChoice({ follow, busy }: { follow: PresenterFollowController; busy: boolean }) {
  const check = follow.status?.lyric_lines;
  const running = follow.pending === "check" || !!check?.running;
  const reason = busy ? "Wait for the import to finish." : follow.pending === "template" ? "Saving the lyric line choice." : follow.lyricLines === 0 ? "Choose how many lyric lines to use first." : undefined;
  return (
    <div className="min-w-0 space-y-2" data-testid="lyric-lines">
      <SettingsSection busy={busy || follow.pending === "template"} columns="single" testId="lyric-lines-setting" width="narrow">
        <Field label="Lyric lines per slide" hint={follow.legacyImportOnly ? "Matches the song file on import until you choose a setting below." : "Keeps Playback’s loaded setlist on this choice when it’s safe to change its screen. Your own cues are left alone."}>
          <Select value={follow.legacyImportOnly ? "legacy" : String(follow.lyricLines)} onChange={(event) => void follow.setLyricLines(Number(event.target.value) as LyricLines)}>
            {follow.legacyImportOnly && <option disabled value="legacy">Match file on import</option>}
            <option value="0">Off</option>
            <option value="1">1 line</option>
            <option value="2">2 lines</option>
            <option value="4">4 lines</option>
          </Select>
        </Field>
      </SettingsSection>
      <ActionRow align="center">
        <ActionButton busy={running} busyLabel="Checking…" label="Check now" reason={reason} onClick={follow.checkLyrics} tone="presentation" />
      </ActionRow>
      <SectionNotice variant="line" tone="info" size="xs">Automatic checks wait until Playback has been stopped for 10 minutes; Check now needs 30 seconds. Nobody may be at its computer for a minute. Check now can run during a service window; use it only when it’s safe.</SectionNotice>
      <LyricLineApproval />
      {follow.lyricError && <SectionNotice variant="line" tone="danger" role="alert">{follow.lyricError}</SectionNotice>}
      {check?.lines === follow.lyricLines && check.lines !== 0 && (
        <div aria-live="polite" data-testid="lyric-lines-status">
          <SectionNotice variant="line" tone="info" size="xs">{check.message}</SectionNotice>
          <ul aria-label="Playback lyric templates" className="space-y-1">
            {check.songs.map((song) => (
              <li data-state={song.state} key={song.id} className="break-words">
                <SectionNotice size="xs" tone={song.state === "failed" ? "danger" : song.state === "update_helper" ? "warning" : "info"} variant="line"><strong>{song.title}:</strong> {song.text}</SectionNotice>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

// ---- 3. the preview ----------------------------------------------------------------------------------------------------------

/** One song of the preview: its title, ONE chip, at most one short phrase. The long sentences are the chip's hover text and the screen-reader text. */
export function PreviewSong({ song, skipped = false }: { song: AddSongsPlan["songs"][number]; skipped?: boolean }) {
  const status = songStatus(song, skipped);
  const fix = templateFixWords(song.auto_presenter);
  return (
    <StatusRow
      attrs={{ "data-action": song.action, "data-status": status.key }}
      chip={<StatusChip column mark={status.mark} testId="add-songs-status" title={status.detail} tone={status.tone} word={status.word} />}
      detail={status.detail}
      extra={(
        <>
          <p className="break-words text-xs text-ink-muted" data-testid="add-songs-auto-presenter">{autoPresenterWords(song.auto_presenter)}</p>
          {fix && <p className="break-words text-xs text-ink" data-testid="add-songs-template-fix">{fix}</p>}
        </>
      )}
      files={status.files}
      phrase={status.phrase}
      testId="add-songs-preview-song"
      title={song.title}
    />
  );
}

/**
 * What a screen step needs, before any is used: the screen unlocked, StagePilot allowed to control ProPresenter, ProPresenter's Search
 * reachable. Each is Ready, Not ready (with one `Do this` line) or Not checked (this computer cannot tell). Only drawn when a song will use
 * the screen. A check that is not ready never stops the import: the songs that need the screen go straight to their default.
 */
export function Preflight({ preflight }: { preflight: NonNullable<AddSongsPlan["preflight"]> }) {
  return (
    <div className="space-y-1" data-ready={preflight.ready} data-testid="add-songs-preflight">
      <h4 className="text-sm font-semibold text-ink">{PREFLIGHT_TITLE}</h4>
      <ul aria-label={PREFLIGHT_TITLE} className="space-y-1">
        {preflight.checks.map((check) => {
          const state = PREFLIGHT_STATE[check.state];
          return (
            <li className="flex flex-wrap items-start gap-x-2 gap-y-0.5 text-sm" data-check={check.id} data-state={check.state} data-testid="add-songs-check" key={check.id}>
              <StatusChip mark={state.mark} title={check.text} tone={state.tone} word={state.word} />
              <span className="min-w-0 break-words font-semibold text-ink">{PREFLIGHT_TITLES[check.id] ?? check.id}</span>
              {check.state !== "ready" && <span className="min-w-0 basis-full break-words text-ink-body sm:basis-auto">{check.text}</span>}
              {check.do_this && <span className="min-w-0 basis-full break-words text-ink" data-testid="add-songs-check-do"><span className="font-semibold">Do this:</span> {check.do_this}</span>}
            </li>
          );
        })}
      </ul>
      {!preflight.ready && <p className="text-sm text-ink-body" data-testid="add-songs-preflight-goes-on">{PREFLIGHT_GOES_ON}</p>}
    </div>
  );
}

/**
 * The preview, short: where the songs go (`Sunday Morning Service \u203A Worship`), ONE neutral line of counts, then one row per song (title,
 * chip, phrase). Red only when something stops the whole import (the playlist). No sentences: the full text is for hover and screen readers.
 */
export function PreviewBody({ add, plan, headingId }: { add: AddSongsController; plan: AddSongsPlan; headingId: string }) {
  const header = add.place === PLACE_END ? null : add.place;
  const around = neighbours(plan.playlist);
  const statuses = plan.songs.map((song) => songStatus(song, add.skipBlocked && isStuck(song)).key);
  const blocked = plan.playlist.blocked;
  return (
    <section aria-labelledby={headingId} className={cx("space-y-2", add.stale && "opacity-60")} data-stale={add.stale || undefined} data-testid="add-songs-preview">
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
        <h3 className="font-semibold text-ink" id={headingId} tabIndex={-1}>Preview</h3>
        <span className="min-w-0 break-words text-sm text-ink-body" data-testid="add-songs-playlist-line" title={around ?? undefined}>{placeHeading(plan, header, END_OF_PLAYLIST)}</span>
      </div>
      {add.stale && <p className="text-sm font-semibold text-warning-text" data-testid="add-songs-stale">{STALE_WORDS}</p>}
      <p className={cx("text-sm tabular-nums", blocked ? "font-semibold text-danger-text" : "text-ink")} data-testid="add-songs-summary">{blocked ? "Playlist is blocked" : summaryParts(statuses).map((part, index) => <Fragment key={part}>{index > 0 && " \u00B7 "}<span className="whitespace-nowrap">{part}</span></Fragment>)}</p>
      {blocked && <span className="sr-only" data-testid="add-songs-playlist-blocked">{blocked}</span>}
      {plan.not_in_setlist && plan.not_in_setlist.length > 0 && (
        <p className="text-sm font-semibold text-warning-text" data-testid="add-songs-not-in-setlist">Not in Playback&rsquo;s setlist: {plan.not_in_setlist.join(", ")}. These will use the Full arrangement, in the key of their Songs library file.</p>
      )}
      {plan.preflight && <Preflight preflight={plan.preflight} />}
      <ol aria-label="What will happen to each song" className="divide-y divide-dashed divide-edge-medium border-y border-edge-medium" data-testid="add-songs-preview-list">
        {plan.songs.map((song) => <PreviewSong key={song.ref_id} skipped={add.skipBlocked && isStuck(song)} song={song} />)}
      </ol>
      {plan.warnings.length > 0 && (
        <ul aria-label="Things to know" className="sr-only" data-testid="add-songs-warnings">
          {plan.warnings.map((warning) => <li key={warning}>{warning}</li>)}
        </ul>
      )}
    </section>
  );
}

/** Beside the button, when something stops it: why, in a few words, as the shared neutral pill (`ReasonPill`). `id` is what the button's `aria-describedby` points at. */
export function Reason({ id, children }: { id: string; children?: ReactNode }) {
  return <ReasonPill id={id} testId="add-songs-reason">{children}</ReasonPill>;
}
