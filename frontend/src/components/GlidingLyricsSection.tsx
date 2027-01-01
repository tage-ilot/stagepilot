import { useEffect, useRef, useState } from "react";
import { configureGlidingLyrics, getGlidingLyrics, saveGlidingLyrics, type GlidingOptions, type GlidingStatus } from "../api";
import { ActionButton, ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Field } from "./ui/Field";
import { Select } from "./ui/Select";
import { Switch } from "./ui/Switch";

export function GlidingLyricsSection({ playing }: { playing: boolean }) {
  const [view, setView] = useState<GlidingStatus | null>(null);
  const [layout, setLayout] = useState("");
  const [confirm, setConfirm] = useState<"install" | "remove" | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<GlidingOptions | null>(null);
  const working = useRef(false);
  const revision = useRef(0);
  const queued = useRef<Partial<GlidingOptions> | null>(null);

  useEffect(() => {
    let mounted = true;
    let poll: ReturnType<typeof setTimeout>;
    async function refresh() {
      const before = revision.current;
      if (!working.current) {
        try {
          const result = await getGlidingLyrics();
          if (mounted && revision.current === before) setView(result);
        } catch (e) {
          if (mounted && revision.current === before) {
            setError((previous) => previous ?? (e instanceof Error ? e.message : "Could not read Stage Screen Animated Movement."));
          }
        }
      }
      if (mounted) poll = setTimeout(() => void refresh(), 1200);
    }
    void refresh();
    return () => { mounted = false; clearTimeout(poll); };
  }, []);

  async function save(next: Partial<GlidingOptions>) {
    if (!options) return;
    setDraft({ ...options, ...next });
    queued.current = { ...queued.current, ...next };
    if (working.current) return;
    working.current = true;
    revision.current++;
    setError(null);
    setBusy(true);
    try {
      while (queued.current) {
        const latest = queued.current;
        queued.current = null;
        setView(await saveGlidingLyrics(latest));
      }
    } catch (e) {
      queued.current = null;
      setError(e instanceof Error ? e.message : "Could not save Stage Screen Animated Movement.");
    } finally {
      working.current = false;
      setDraft(null);
      setBusy(false);
    }
  }

  async function setup() {
    if (!confirm || working.current || playing) return;
    working.current = true;
    revision.current++;
    setError(null);
    setBusy(true);
    setConfirm(null);
    try {
      setView(await configureGlidingLyrics(confirm === "remove" ? null : picked));
      setLayout("");
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not change Stage Screen Animated Movement setup.");
    } finally {
      working.current = false;
      setBusy(false);
    }
  }

  const options = draft ?? view?.options;
  const picked = layout || view?.original || "";
  const live = !!(view?.running || view?.starting || view?.restoring);
  const selected = view?.layouts.find((choice) => choice.id === picked);
  // A chosen screen can be gone from ProPresenter: then the choice has to be made again.
  const chosen = options?.screens.filter((id) => view?.screens.some((s) => s.id === id)) ?? [];
  const pick = !!view && (view.screens.length > 1 || chosen.length !== options?.screens.length);
  const canTurnOn = !!(view?.installed && !view.update && (pick ? chosen.length : view.screens.length === 1));
  const message = error ?? selected?.unavailable ?? (confirm && playing ? "Stop playback before restarting ProPresenter." : view?.status);

  return (
    <SettingsSection title="Stage Screen Animated Movement" columns="single" divided testId="gliding-lyrics">
      {view?.available && options && <>
        <Switch label="Stage Screen Animated Movement" checked={options.enabled} disabled={busy || view.restoring || (!options.enabled && !canTurnOn)} onChange={(e) => void save({ enabled: e.target.checked })} />
        <Field label={`Glide time: ${options.seconds.toFixed(1)} s`}>
          <input aria-label="Glide time" aria-valuetext={`${options.seconds.toFixed(1)} seconds`} className="w-full min-w-0 accent-primary" disabled={Boolean(confirm) || (busy && !draft)} type="range" min={0.5} max={5} step={0.1} value={options.seconds} onChange={(e) => void save({ seconds: e.target.valueAsNumber })} />
        </Field>
        {view.installed && pick && <fieldset className="grid min-w-0 gap-2" disabled={live || busy}>
          <legend className="mb-2 text-type-body-sm text-ink-muted">Stage screens</legend>
          {view.screens.map((s) => <Switch key={s.id} label={s.name} checked={options.screens.includes(s.id)} disabled={!s.eligible} onChange={(e) => void save({ screens: e.target.checked ? [...chosen, s.id] : chosen.filter((id) => id !== s.id) })} />)}
        </fieldset>}
        {!view.installed && <Field label="Stage layout">
          <Select aria-label="Stage layout" placeholder="Choose a layout" value={picked} onChange={(e) => setLayout(e.target.value)}>
            {view.layouts.map((choice) => <option value={choice.id} key={choice.id}>{choice.name}</option>)}
          </Select>
        </Field>}
        {confirm ? <SectionNotice tone="warning" group="Confirm ProPresenter restart" actions={<ActionRow>
          <ActionButton label="Restart ProPresenter" tone="presentation" disabled={busy || playing || live} onClick={() => void setup()} />
          <ActionButton label="Cancel" onClick={() => setConfirm(null)} />
        </ActionRow>}>
          ProPresenter will close and reopen, and nothing stays on its screens. Confirm it is not live.
          {view.installed && " Changes you made to the “(animated)” stage layout are lost. Your own layout stays as it is."}
        </SectionNotice> : <ActionRow>
          <ActionButton label={view.installed ? "Update" : "Set up"} tone="presentation" disabled={busy || playing || live || !selected || !!selected.unavailable} onClick={() => setConfirm("install")} />
          {view.installed && <ActionButton label="Remove" disabled={busy || playing || live} onClick={() => setConfirm("remove")} />}
        </ActionRow>}
      </>}
      <SectionNotice tone={error || selected?.unavailable ? "danger" : "info"} role={error ? "alert" : "status"} variant="line">{message ?? "Loading Stage Screen Animated Movement…"}</SectionNotice>
    </SettingsSection>
  );
}
