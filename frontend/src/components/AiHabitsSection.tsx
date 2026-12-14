import { useEffect, useId, useRef, useState } from "react";
import { agentText, PREFERENCE_WORDS, preferenceSource, preferenceText, type AgentHabit, type AgentHabits, type AgentPreference, type AgentPreferences } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";
import { Select } from "./ui/Select";
import { Switch } from "./ui/Switch";

export type HabitsApi = Pick<typeof agentAdmin, "habits" | "forgetHabit" | "forgetAllHabits" | "setLearning" | "preferences" | "savePreference" | "deletePreference">;

const statusWords: Record<AgentHabit["status"], string> = {
  suggested: "Your AI is told about this when it prepares a service for you.",
  learning: "Still learning. It needs a few more services done the same way.",
  stopped: "Stopped. You left this out twice recently, so your AI is not told about it.",
};
const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);
const keyWords = (key: string) => PREFERENCE_WORDS[key]?.label ?? agentText(key, 60);

function problem(cause: unknown, fallback: string): string {
  // The server's own words for a value it refused ("ProPresenter has no playlist with that id.").
  if (cause instanceof ApiError && (cause.status === 422 || cause.status === 409)) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/** One preference's value box: a switch of words for Auto-Presenter, text for the rest. */
function PreferenceEditor({ name, initial, busy, onSave, onCancel }: {
  name: string; initial: string | boolean | null; busy: boolean; onSave: (value: string | boolean) => void; onCancel: () => void;
}) {
  const [value, setValue] = useState<string>(typeof initial === "boolean" ? (initial ? "on" : "off") : (initial ?? ""));
  const words = PREFERENCE_WORDS[name];
  const limit = name === "notes" ? 200 : name === "songs.after_header" ? 80 : 128;
  return <form className="space-y-2" onSubmit={(event) => {
    event.preventDefault();
    if (name === "auto_presenter.default") onSave(value === "on");
    else if (value.trim()) onSave(value.trim());
  }}>
    <Field label={keyWords(name)} hint={words?.hint}>
      {name === "auto_presenter.default"
        ? <Select value={value === "off" ? "off" : "on"} onChange={(e) => setValue(e.target.value)}><option value="on">On</option><option value="off">Off</option></Select>
        : <Input autoComplete="off" maxLength={limit} required value={value} onChange={(e) => setValue(e.target.value)} />}
    </Field>
    <ActionRow>
      <Button type="submit" variant="primary" disabled={busy}>Save preference</Button>
      <Button type="button" variant="secondary" onClick={onCancel}>Cancel</Button>
    </ActionRow>
  </form>;
}

export function AiHabitsSection({ api = agentAdmin }: { api?: HabitsApi }) {
  const noteId = useId();
  const [habits, setHabits] = useState<AgentHabits | null>(null);
  const [prefs, setPrefs] = useState<AgentPreferences | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [confirmAll, setConfirmAll] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [adding, setAdding] = useState("");
  const [revision, setRevision] = useState(0);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    const abort = new AbortController();
    void Promise.all([api.habits(abort.signal), api.preferences(abort.signal)]).then(([learned, saved]) => {
      if (!abort.signal.aborted) { setHabits(learned); setPrefs(saved); }
    }).catch((cause) => {
      if (!abort.signal.aborted) setError(problem(cause, "Couldn't load what StagePilot has learned. Try again."));
    });
    return () => abort.abort();
  }, [api, revision]);
  const reload = () => setRevision((value) => value + 1);
  const run = async (work: () => Promise<void>, fallback: string, done = "") => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); if (alive.current) { setNotice(done); reload(); } }
    catch (cause) { if (alive.current) setError(problem(cause, fallback)); }
    finally { if (alive.current) setBusy(false); }
  };
  const learning = habits?.learning ?? true;
  const unused = (prefs?.allowed_keys ?? []).filter((key) => !prefs?.preferences.some((p) => p.key === key));
  const save = (key: string) => (value: string | boolean) => void run(async () => {
    await api.savePreference(key, value);
    if (alive.current) { setEditing(null); setAdding(""); }
  }, "Couldn't save that preference. Try again.", "Preference saved.");
  const row = (p: AgentPreference) => <li className="space-y-1 break-words py-2 text-sm" data-testid="preference" key={p.key}>
    <p className="font-semibold text-ink">{keyWords(p.key)}</p>
    {editing === p.key
      ? <PreferenceEditor name={p.key} initial={p.value} busy={busy} onSave={save(p.key)} onCancel={() => setEditing(null)} />
      : <>
        <p data-testid="preference-value">{preferenceText(p.value)}</p>
        <p className="text-ink-muted" data-testid="preference-source">{preferenceSource(p.source)}</p>
        <ActionRow>
          <Button aria-label={`Edit ${keyWords(p.key)}`} type="button" variant="secondary" disabled={busy} onClick={() => { setAdding(""); setEditing(p.key); }}>Edit</Button>
          <Button aria-label={`Delete ${keyWords(p.key)}`} type="button" variant="secondary" disabled={busy} onClick={() => void run(async () => { await api.deletePreference(p.key); }, "Couldn't delete that preference. Try again.", "Preference deleted.")}>Delete</Button>
        </ActionRow>
      </>}
  </li>;
  return <>
    <SettingsSection columns="single" divided title="What StagePilot has learned" testId="ai-learned">
      <Switch label="Learn from how I set things up" aria-describedby={noteId} disabled={busy || habits === null} checked={learning}
        onChange={(e) => { const enabled = e.target.checked; void run(async () => { await api.setLearning(enabled); }, "Couldn't change learning. Try again."); }} />
      <SectionNotice id={noteId} tone="info" variant="line" quiet>
        What it notices stays on this computer and is never sent anywhere. {learning ? "Your AI can ask what you usually do and still needs your approval for everything." : "Learning is off: nothing new is remembered. What is listed stays until you forget it."}
      </SectionNotice>
      {habits === null && !error && <SectionNotice tone="info" variant="line" quiet>Checking…</SectionNotice>}
      {habits !== null && habits.habits.length === 0 && <SectionNotice tone="info" variant="line" quiet testId="learned-empty">
        {learning ? "Nothing yet. After a few Sundays of setting up the same way, what StagePilot noticed will appear here." : "Nothing is being noticed while learning is off."}
      </SectionNotice>}
      {habits !== null && habits.habits.length > 0 && <ul aria-label="What StagePilot has learned" className="divide-y divide-edge-subtle">
        {habits.habits.map((habit) => <li className="space-y-1 break-words py-2 text-sm" data-testid="learned-habit" key={habit.id}>
          <p className="font-semibold text-ink">{agentText(habit.context, 80)}: {agentText(habit.step, 160)}</p>
          <p className="text-ink-muted">{capital(agentText(habit.evidence, 160))}{habit.last_done ? ` · Last done ${agentText(habit.last_done, 20)}` : ""}</p>
          <p>{statusWords[habit.status] ?? statusWords.learning}</p>
          <Button aria-label={`Forget this: ${agentText(habit.context, 80)}: ${agentText(habit.step, 160)}`} type="button" variant="secondary" disabled={busy}
            onClick={() => void run(async () => { await api.forgetHabit(habit.id); }, "Couldn't forget that. Try again.", "Forgotten.")}>Forget this</Button>
        </li>)}
      </ul>}
      {habits !== null && habits.habits.length > 0 && !confirmAll && <ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => setConfirmAll(true)}>Forget everything</Button>
      </ActionRow>}
      {confirmAll && <SectionNotice group="Confirm forget everything" tone="warning" actions={<ActionRow>
        <Button type="button" variant="secondary" onClick={() => setConfirmAll(false)}>Keep it</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(async () => { await api.forgetAllHabits(); if (alive.current) setConfirmAll(false); }, "Couldn't forget everything. Try again.", "Everything StagePilot learned was forgotten.")}>Confirm forget everything</Button>
      </ActionRow>}>StagePilot will forget everything it learned from how you set things up. Your preferences stay.</SectionNotice>}
    </SettingsSection>
    <SettingsSection columns="single" divided title="Preferences" testId="ai-preferences">
      {prefs !== null && prefs.preferences.length === 0 && <SectionNotice tone="info" variant="line" quiet testId="preferences-empty">No preferences yet. Add one, or let your AI add one you can change or delete here.</SectionNotice>}
      {prefs !== null && prefs.preferences.length > 0 && <ul aria-label="Preferences" className="divide-y divide-edge-subtle">{prefs.preferences.map(row)}</ul>}
      {prefs !== null && unused.length > 0 && (adding === "" ? <Field label="Add a preference">
        <Select aria-label="Add a preference" value="" onChange={(e) => { setEditing(null); setAdding(e.target.value); }} placeholder="Choose one…">
          {unused.map((key) => <option key={key} value={key}>{keyWords(key)}</option>)}
        </Select>
      </Field> : <PreferenceEditor name={adding} initial={adding === "auto_presenter.default" ? true : ""} busy={busy} onSave={save(adding)} onCancel={() => setAdding("")} />)}
    </SettingsSection>
    {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => { setError(""); reload(); }}>Try again</Button>}>{error}</SectionNotice>}
  </>;
}
