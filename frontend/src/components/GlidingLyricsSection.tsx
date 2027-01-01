import { useEffect, useRef, useState } from "react";
import { configureGlidingLyrics, getGlidingLyrics, saveGlidingLyrics, type GlidingOptions, type GlidingStatus } from "../api";
import { ActionButton, ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Field } from "./ui/Field";
import { Select } from "./ui/Select";
import { Switch } from "./ui/Switch";

/** As many stage screens can be animated at once. */
const MAX_SCREENS = 2;
const LEAVE = "leave";
const SCREEN_STATE = { on: "Animated", starting: "Checking the picture…", restoring: "Going back to its regular layout…", regular: "Regular layout" } as const;

export function GlidingLyricsSection({ playing }: { playing: boolean }) {
  const [view, setView] = useState<GlidingStatus | null>(null);
  /** The layouts picked here but not set up yet, by screen. */
  const [picks, setPicks] = useState<Record<string, string>>({});
  /** The layouts to set up, none to remove it, exactly as they were when the person asked for it. */
  const [confirm, setConfirm] = useState<{ layouts: string[]; turnOn?: boolean } | null>(null);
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
      setView(await configureGlidingLyrics(confirm.layouts));
      setPicks({});
      if (confirm.turnOn) setView(await saveGlidingLyrics({ enabled: true }));
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not change Stage Screen Animated Movement setup.");
    } finally {
      working.current = false;
      setBusy(false);
    }
  }

  const options = draft ?? view?.options;
  const live = !!(view?.running || view?.starting || view?.restoring);
  const screens = view?.screens ?? [];
  // Up to two stage screens are all animated, unless one is left out. Of more, two are chosen.
  const choose = screens.length > MAX_SCREENS;
  const chosen = options?.screens.filter((id) => screens.some((s) => s.id === id)) ?? [];
  const animated = choose || chosen.length ? chosen.flatMap((id) => screens.filter((s) => s.id === id)) : screens;
  const layoutOf = (id: string) => view?.layouts.find((choice) => choice.id.toLowerCase() === id.toLowerCase());
  const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
  /** The layout of a screen when nobody has picked another one here. */
  function usual(screen: GlidingStatus["screens"][number]): string {
    const now = layoutOf(screen.layout);
    if (view?.originals.length) return screen.set_up ?? "";
    return now && !now.unavailable ? now.id : "";
  }
  const picked = (screen: GlidingStatus["screens"][number]) => layoutOf(picks[screen.id] ?? usual(screen))?.id ?? "";
  // A layout whose screen is not connected now stays set up.
  const unseen = view?.originals.filter((id) => !animated.some((s) => same(usual(s), id))).map((id) => layoutOf(id)?.id ?? "") ?? [];
  const layouts = [...new Set([...animated.map(picked), ...unseen].filter(Boolean))];
  const unusable = layouts.length > MAX_SCREENS ? "Two layouts are already set up. Choose Remove, then set up the ones you want." : layouts.map((id) => layoutOf(id)?.unavailable).find(Boolean);
  // What the person changed in a layout needs no setup: the switch brings it in.
  const changed = !!view?.changed;
  const different = layouts.length !== view?.originals.length || layouts.some((id) => !view.originals.some((old) => same(old, id)));
  const canTurnOn = !!(view?.installed && animated.length && (!view.update || (changed && layouts.length && !unusable && !playing)));
  const message = error ?? unusable ?? (confirm && playing ? "Stop playback before restarting ProPresenter."
    : view?.available && !screens.length ? "Open ProPresenter to see its stage screens." : view?.status);

  function pickLayout(screen: string, value: string) {
    if (value !== LEAVE) setPicks((all) => ({ ...all, [screen]: value }));
    if (choose) return;
    const others = screens.filter((s) => s.id !== screen).map((s) => s.id);
    if (value === LEAVE) void save({ screens: others });
    else if (!animated.some((s) => s.id === screen)) void save({ screens: [] });
  }
  function pickScreen(place: number, id: string) {
    const next = [chosen[0] ?? "", chosen[1] ?? ""];
    if (next[1 - place] === id) next[1 - place] = next[place]!;
    next[place] = id;
    void save({ screens: next.filter(Boolean) });
  }

  return (
    <SettingsSection title="Stage Screen Animated Movement" columns="single" divided testId="gliding-lyrics">
      {view?.available && options && <>
        <Switch label="Stage Screen Animated Movement" checked={options.enabled} disabled={busy || (!options.enabled && (live || !canTurnOn || !!confirm))} onChange={(e) => e.target.checked && changed ? setConfirm({ layouts, turnOn: true }) : void save({ enabled: e.target.checked })} />
        <Field label={`Glide time: ${options.seconds.toFixed(1)} s`}>
          <input aria-label="Glide time" aria-valuetext={`${options.seconds.toFixed(1)} seconds`} className="w-full min-w-0 accent-primary" disabled={Boolean(confirm) || (busy && !draft)} type="range" min={0.5} max={5} step={0.1} value={options.seconds} onChange={(e) => void save({ seconds: e.target.valueAsNumber })} />
        </Field>
        {choose && ["First animated screen", "Second animated screen"].map((label, place) => (
          <Field key={label} label={label}>
            <Select aria-label={label} placeholder={place ? undefined : "Choose a stage screen"} disabled={live || busy || (place === 1 && !chosen.length)} value={chosen[place] ?? ""} onChange={(e) => pickScreen(place, e.target.value)}>
              {place === 1 && <option value="">None</option>}
              {screens.map((s) => <option value={s.id} key={s.id}>{s.name}</option>)}
            </Select>
          </Field>
        ))}
        {!live && (choose ? animated : screens).map((s) => {
          const label = screens.length > 1 ? `Layout on ${s.name}` : "Stage layout";
          const out = !animated.includes(s);
          return (
            <Field key={s.id} label={label}>
              <Select aria-label={label} placeholder="Choose a layout" disabled={busy || Boolean(confirm)} value={out ? LEAVE : picked(s)} onChange={(e) => pickLayout(s.id, e.target.value)}>
                {!choose && screens.length > 1 && (out || animated.length > 1) && <option value={LEAVE}>Not animated</option>}
                {view.layouts.map((choice) => <option value={choice.id} key={choice.id}>{choice.name}</option>)}
              </Select>
            </Field>
          );
        })}
        {live && screens.length > 1 && <ul className="grid gap-1 text-type-body-sm text-ink-muted" aria-label="Stage screens">
          {animated.map((s) => <li key={s.id}>{s.name}: {s.state === "regular" && s.note ? `${SCREEN_STATE.regular}. ${s.note}` : SCREEN_STATE[s.state]}</li>)}
        </ul>}
        {confirm ? <SectionNotice tone="warning" group="Confirm ProPresenter restart" actions={<ActionRow>
          <ActionButton label="Restart ProPresenter" tone="presentation" disabled={busy || playing || live} onClick={() => void setup()} />
          {confirm.turnOn && !view.update && <ActionButton label="Turn on without that layout" disabled={busy} onClick={() => { setConfirm(null); void save({ enabled: true }); }} />}
          <ActionButton label="Cancel" onClick={() => setConfirm(null)} />
        </ActionRow>}>
          {confirm.turnOn && "You changed a stage layout, and ProPresenter shows the change in the animation after a restart. "}
          ProPresenter will close and reopen, and nothing stays on its screens. Confirm it is not live.
          {view.installed && " Changes you made to the “(animated)” stage layout are lost. Your own layout stays as it is."}
        </SectionNotice> : <ActionRow>
          {(!view.installed || different || (view.update && !changed)) && <ActionButton label={!view.installed ? "Set up" : view.update && !changed ? "Repair" : "Use these layouts"} tone="presentation" disabled={busy || playing || live || !layouts.length || !!unusable} onClick={() => setConfirm({ layouts })} />}
          {view.installed && <ActionButton label="Remove" disabled={busy || playing || live} onClick={() => setConfirm({ layouts: [] })} />}
        </ActionRow>}
      </>}
      <SectionNotice tone={error || unusable ? "danger" : "info"} role={error ? "alert" : "status"} variant="line">{message ?? "Loading Stage Screen Animated Movement…"}</SectionNotice>
    </SettingsSection>
  );
}
