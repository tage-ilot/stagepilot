import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { OTHER_APPS_FULL, OTHER_APPS_HINT, OTHER_APPS_MOST, OTHER_APPS_REMOVED, OTHER_APPS_TITLE } from "../connectChatApps";
import { agentError } from "../hooks/useAgentAccess";
import { ReasonButton, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";

export type ReturnAddressApi = Pick<typeof agentAdmin, "oauth" | "setRedirectAllow">;

/** The server's own words, except for a sign-in problem, which has one sentence everywhere. */
function said(cause: unknown, fallback: string): string {
  if (cause instanceof ApiError && cause.status !== 401 && cause.status !== 403) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/**
 * The return addresses a person added for apps StagePilot does not know: see, add, remove. The server decides what an address may be, and
 * its answer is what is drawn. LAN and desktop only: the page does not draw it for a phone, and the server refuses the route there.
 */
export function ReturnAddresses({ api = agentAdmin }: { api?: ReturnAddressApi }) {
  /** `null` until the server has said which addresses there are: nothing is added to a list nobody has seen. */
  const [list, setList] = useState<string[] | null>(null);
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const lock = useRef(false);
  const alive = useRef(false);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);

  const load = useCallback(() => {
    void api.oauth().then(
      (web) => { if (alive.current) { setList(web.redirect_allow); setError(""); } },
      (cause: unknown) => { if (alive.current) setError(said(cause, "Couldn't read the addresses. Try again.")); },
    );
  }, [api]);
  useEffect(load, [load]);

  // The route replaces the whole list, so each change starts from the list as it is now, not as this page last saw it.
  const change = async (edit: (now: string[]) => string[], fallback: string): Promise<boolean> => {
    if (lock.current) return false;
    lock.current = true;
    setBusy(true); setError(""); setNotice("");
    try {
      const now = (await api.oauth()).redirect_allow;
      if (alive.current) setList(now);
      const saved = await api.setRedirectAllow(edit(now));
      if (alive.current) setList(saved.redirect_allow);
      return alive.current;
    } catch (cause) {
      if (alive.current) setError(said(cause, fallback));
      return false;
    } finally {
      lock.current = false;
      if (alive.current) setBusy(false);
    }
  };

  const full = list !== null && list.length >= OTHER_APPS_MOST;
  const typed = address.trim();
  const add = async (event: FormEvent) => {
    event.preventDefault();
    if (full || !typed) return;
    if (await change((now) => [...now, typed], "Couldn't add the address. Try again.")) { setAddress(""); setNotice("Added. Connect again from the app."); }
  };
  const remove = async (gone: string) => {
    if (await change((now) => now.filter((one) => one !== gone), "Couldn't remove the address. Try again.")) { setNotice(OTHER_APPS_REMOVED); input.current?.focus(); }
  };

  return <SettingsSection columns="single" divided testId="return-addresses" title={OTHER_APPS_TITLE}>
    {list !== null && list.length > 0 && <ul className="divide-y divide-edge-subtle">
      {list.map((one) => <li className="flex flex-wrap items-center justify-between gap-3 py-2" key={one}>
        <code className="min-w-0 break-all font-mono text-type-body-sm text-ink-body">{one}</code>
        <Button aria-label={`Remove ${one}`} disabled={busy} onClick={() => void remove(one)} type="button" variant="secondary">Remove</Button>
      </li>)}
    </ul>}
    {list !== null && <form className="space-y-3" noValidate onSubmit={(event) => void add(event)}>
      <Field hint={OTHER_APPS_HINT} label="Return address">
        <Input autoCapitalize="none" autoComplete="off" inputMode="url" onChange={(event) => setAddress(event.target.value)} placeholder="https://app.example.com/callback" ref={input} spellCheck={false} value={address} />
      </Field>
      <ReasonButton disabled={busy} reason={full ? OTHER_APPS_FULL : typed ? undefined : "Paste the app's return address first."} tone="backend" type="submit" variant="tinted">{busy ? "Saving…" : "Add address"}</ReasonButton>
      {full && <SectionNotice quiet tone="info" variant="line">{OTHER_APPS_FULL}</SectionNotice>}
    </form>}
    {notice && <SectionNotice live role="status" tone="success" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice actions={list === null ? <Button onClick={load} type="button" variant="secondary">Try again</Button> : undefined} role="alert" tone="danger" variant="line">{error}</SectionNotice>}
  </SettingsSection>;
}
