import { useEffect, useId, useState } from "react";

import type { AddSongsFallbackRequest, AddSongsSongResult } from "../propresenterLink";
import {
  CANCEL_PICK, CONTINUE, defaultWords, DO_THIS, IMPORT_CODES, NO_SONGS_LISTED, PICK_A_SONG, PICK_ANOTHER, SKIP_THIS, SKIPPED_BY_HAND, SONGS_NOT_LISTED, TRY_AGAIN_SONG, TRY_IMPORT_AGAIN,
  fileWords,
} from "./addSongsWording";
import { Button } from "./ui/Button";
import { Select } from "./ui/Select";

type Way = "default" | "retry" | "pick" | "skip";

/**
 * A song that could not be done the normal way (`status: needs_choice`): the REAL reason in one plain sentence, ONE line that says what to do
 * (`Do this`), then the ways out as radios with the pre-selected default FIRST, and one **Continue** that applies the selected one through a
 * second apply (nothing else changes; the playlist is saved again first). The alternatives are always there: **Try the import again**,
 * **Pick another ProPresenter song** (a chooser of ProPresenter's Songs library only) and **Skip this song** (never blocks: the row then says to
 * add it by hand in ProPresenter). A song with no default (ProPresenter has no song to use as a pattern) starts on the first alternative.
 */
export function SongChoice({ result, busy, onContinue, onRetry, onSkip, loadFiles }: {
  result: AddSongsSongResult;
  busy: boolean;
  onContinue: (how: AddSongsFallbackRequest) => void;
  onRetry: () => void;
  onSkip: () => void;
  loadFiles: () => Promise<string[]>;
}) {
  const uid = useId();
  const offer = result.offer;
  const fallback = offer?.default === "same_title" || offer?.default === "skeleton" ? offer.default : null;
  const [way, setWay] = useState<Way>(fallback ? "default" : "retry");
  const [files, setFiles] = useState<string[] | "error" | null>(null);
  const [file, setFile] = useState("");
  const retryWords = IMPORT_CODES.has(result.code ?? "") ? TRY_IMPORT_AGAIN : TRY_AGAIN_SONG;

  // The chooser's files are read only when the person asks for it, once.
  useEffect(() => {
    if (way !== "pick" || files !== null) return undefined;
    let alive = true;
    loadFiles().then((list) => { if (alive) setFiles(list); }, () => { if (alive) setFiles("error"); });
    return () => { alive = false; };
  }, [way, files, loadFiles]);

  const ready = way !== "pick" || (file !== "" && Array.isArray(files) && files.includes(file));
  const go = () => {
    if (!ready || busy) return;
    if (way === "default" && fallback) onContinue({ kind: fallback });
    else if (way === "pick") onContinue({ kind: "pick", file });
    else if (way === "retry") onRetry();
    else if (way === "skip") onSkip();
  };

  const option = (value: Way, label: string, hint?: string | null) => (
    <label className="flex min-h-ds-touch-target cursor-pointer items-start gap-2 py-1 text-sm text-ink" key={value}>
      <input checked={way === value} className="mt-1 size-4 flex-none accent-[var(--color-integration-presentation)]" data-testid={`add-songs-way-${value}`} disabled={busy} name={`${uid}-way`} onChange={() => setWay(value)} type="radio" value={value} />
      <span className="min-w-0 break-words">
        <span className="font-semibold">{label}</span>
        {hint && <span className="block text-ink-body" data-testid={`add-songs-way-${value}-hint`}>{hint}</span>}
      </span>
    </label>
  );

  return (
    <div className="space-y-2 border-l-2 border-warning pl-3" data-testid="add-songs-choice">
      <p className="break-words text-sm text-ink" data-testid="add-songs-reason-text">{result.text}</p>
      {result.do_this && <p className="break-words text-sm text-ink" data-testid="add-songs-do-this"><span className="font-semibold">{DO_THIS}:</span> {result.do_this}</p>}
      <fieldset className="m-0 min-w-0 border-0 p-0">
        <legend className="sr-only">What to do with {result.title}</legend>
        {fallback && offer && option("default", fallback === "skeleton" ? "Make a copy with no lyrics yet" : "Copy the song of the same title", defaultWords(offer))}
        {!fallback && offer?.text && <p className="text-sm text-ink-body" data-testid="add-songs-no-default">{offer.text}</p>}
        {option("retry", retryWords)}
        {option("pick", PICK_ANOTHER)}
        {way === "pick" && (
          <div className="pb-1 pl-6" data-testid="add-songs-song-chooser">
            {files === null && <p className="text-sm text-ink-muted" role="status">Looking at the Songs library{"\u2026"}</p>}
            {files === "error" && <p className="text-sm text-danger-text" role="alert">{SONGS_NOT_LISTED}</p>}
            {Array.isArray(files) && files.length === 0 && <p className="text-sm text-ink-muted">{NO_SONGS_LISTED}</p>}
            {Array.isArray(files) && files.length > 0 && (
              <label className="block text-sm text-ink-body">
                <span className="mb-1 block">{PICK_A_SONG}</span>
                <Select data-testid="add-songs-song-select" disabled={busy} onChange={(event) => setFile(event.target.value)} placeholder={"Choose a song\u2026"} value={file}>
                  {files.map((candidate) => <option key={candidate} value={candidate}>{fileWords(candidate)}</option>)}
                </Select>
              </label>
            )}
            <button className="mt-1 min-h-ds-touch-target text-sm text-integration-presentation-text underline" onClick={() => { setWay(fallback ? "default" : "retry"); setFile(""); }} type="button">{CANCEL_PICK}</button>
          </div>
        )}
        {option("skip", SKIP_THIS, SKIPPED_BY_HAND)}
      </fieldset>
      <div>
        <Button data-testid="add-songs-continue" disabled={!ready || busy} onClick={go} size="touch" tone="presentation" variant="primary">{CONTINUE}</Button>
      </div>
    </div>
  );
}

/** The row of a song the person skipped: it is not in the playlist and blocks nothing; the one thing left to say is that it can be added by hand. */
export function SongSkipped() {
  return <p className="text-sm text-ink-body" data-testid="add-songs-skipped">{SKIPPED_BY_HAND}</p>;
}
