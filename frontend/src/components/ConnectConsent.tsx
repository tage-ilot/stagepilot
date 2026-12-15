import { useEffect, useRef, useState } from "react";

import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { appName, safeRedirect, type ConnectRequest } from "../connectConsent";
import { ActionRow, ReasonButton, SectionNotice, SettingsSection, StatusSummary } from "./sections";
import { Field } from "./ui/Field";
// eslint-disable-next-line no-restricted-imports -- page-specific: the Allow screen is one standalone page, not a connection page, so it has no PanelLayout header, status pill or Save bar.
import { Panel } from "./ui/Panel";
import { Select } from "./ui/Select";

type Scope = "read" | "propose";
const ACCESS_WORDS: Record<Scope, string> = {
  propose: "Can look and, while Allow MCP actions is on, change my setup",
  read: "Can only look",
};

type Phase =
  | { kind: "loading" }
  | { kind: "ready"; request: ConnectRequest }
  | { kind: "gone"; text: string }
  | { kind: "sent"; host: string }
  | { kind: "viewer" };

/** The plain words for a request that cannot be answered. The server's own sentence is used where it is one. */
function goneText(cause: unknown): string {
  if (cause instanceof ApiError && (cause.status === 409 || cause.status === 410) && cause.message) return agentText(cause.message, 300);
  return "This connection request is not there any more. It may have expired, been answered or been replaced. Start again from the app.";
}

/**
 * The page a web AI app sends a person to (`/?connect=<id>`): who is asking, where the browser goes back to, what
 * the app could do, and Allow or Don't allow. The app's name is UNTRUSTED text: it is only ever drawn as text, capped,
 * with credential-shaped words removed. Nothing here answers by itself: no timer, no auto-submit.
 */
export function ConnectConsent({ id, isOperator, onLeave, framed = false, loadRequest = agentAdmin.oauthRequest, decide = agentAdmin.oauthDecide, navigate = (url) => window.location.assign(url) }: {
  id: string;
  /** Only a signed-in Operator may answer; a Viewer is told to ask the owner and nothing is fetched. */
  isOperator: boolean;
  /** "Open StagePilot": leave this page for the dashboard (the request id is forgotten). */
  onLeave: () => void;
  loadRequest?: (id: string, signal?: AbortSignal) => Promise<ConnectRequest>;
  decide?: (id: string, allow: boolean, scope?: Scope) => Promise<{ redirect: string }>;
  navigate?: (url: string) => void;
  /** Drawn inside the gallery's frame instead of as the whole page. */
  framed?: boolean;
}) {
  const [phase, setPhase] = useState<Phase>(isOperator ? { kind: "loading" } : { kind: "viewer" });
  const [scope, setScope] = useState<Scope>("propose");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const answering = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    if (!isOperator) { setPhase({ kind: "viewer" }); return; }
    const abort = new AbortController();
    setPhase({ kind: "loading" });
    void loadRequest(id, abort.signal).then((request) => {
      if (abort.signal.aborted) return;
      setScope(request.scope_requested === "read" ? "read" : "propose");
      setPhase({ kind: "ready", request });
    }).catch((cause) => {
      if (!abort.signal.aborted) setPhase({ kind: "gone", text: goneText(cause) });
    });
    return () => abort.abort();
  }, [id, isOperator, loadRequest]);
  useEffect(() => { heading.current?.focus(); }, [phase.kind]);

  const answer = async (allow: boolean) => {
    if (phase.kind !== "ready" || answering.current) return;
    answering.current = true;
    setBusy(true); setError("");
    const { request } = phase;
    try {
      const chosen: Scope = request.scope_requested === "read" ? "read" : scope;
      const done = await decide(request.id, allow, allow ? chosen : undefined);
      const target = safeRedirect(done.redirect, request.redirect_host, request.loopback);
      if (!target) {
        setError("StagePilot could not send you back to the app safely, so it stayed here. Close this page and start again from the app.");
        return;
      }
      setPhase({ kind: "sent", host: request.redirect_host ?? "" });
      navigate(target);
    } catch (cause) {
      if (cause instanceof ApiError && [404, 409, 410].includes(cause.status)) setPhase({ kind: "gone", text: goneText(cause) });
      else if (cause instanceof ApiError && cause.status === 400 && cause.message) setError(agentText(cause.message, 300));
      else setError("Couldn't send your answer. Try again.");
    } finally {
      answering.current = false;
      setBusy(false);
    }
  };

  const request = phase.kind === "ready" ? phase.request : null;
  const name = request ? appName(request.client_name) : "";
  const host = request?.redirect_host ? agentText(request.redirect_host, 100) : "an address StagePilot could not read";
  const official = request?.known_app ?? null;
  const reason = phase.kind === "loading" ? "Loading the request…" : busy ? "Working…" : undefined;

  return <main className={framed ? "px-1 py-2" : "grid min-h-screen place-items-center px-4 py-8"} data-testid="connect-consent">
    <Panel as="div" className="w-full max-w-xl" tone="backend" variant="setup">
      <p className="font-type-kicker text-type-kicker uppercase text-ink-muted">Connect an app</p>
      <h1 className="mt-2 break-words text-type-h1 font-bold text-ink" ref={heading} tabIndex={-1}>
        {phase.kind === "ready" ? <>{name} wants to connect to your StagePilot</> : phase.kind === "sent" ? "Sending you back" : phase.kind === "viewer" ? "Connecting an app" : phase.kind === "gone" ? "This request cannot be answered" : "An app wants to connect to your StagePilot"}
      </h1>

      {phase.kind === "loading" && <SectionNotice tone="info" variant="line" role="status">Checking the request…</SectionNotice>}
      {phase.kind === "viewer" && <div className="mt-4 space-y-4">
        <SectionNotice tone="info">Ask the owner of this StagePilot to approve this.</SectionNotice>
        <ActionRow><ReasonButton onClick={onLeave} size="touch" type="button" variant="secondary">Open StagePilot</ReasonButton></ActionRow>
      </div>}
      {phase.kind === "gone" && <div className="mt-4 space-y-4">
        <SectionNotice tone="warning">{phase.text}</SectionNotice>
        <ActionRow><ReasonButton onClick={onLeave} size="touch" type="button" variant="secondary">Open StagePilot</ReasonButton></ActionRow>
      </div>}
      {phase.kind === "sent" && <div className="mt-4 space-y-4">
        <SectionNotice tone="info" role="status">Sending you back to {agentText(phase.host, 100)}… If nothing happens, close this page.</SectionNotice>
      </div>}

      {(phase.kind === "loading" || phase.kind === "ready") && <div className="mt-4 space-y-4">
        {request && request.unfamiliar && <SectionNotice tone="warning" title="Not a known app">
          StagePilot does not recognise this app. The name below is whatever the app calls itself.
        </SectionNotice>}
        {request?.loopback && <SectionNotice tone="warning" title="This app runs on the computer you are using now">
          It will hand your answer to a program on this computer, not to a website.
        </SectionNotice>}
        {request && <StatusSummary label="Who is asking" variant="cards" items={[
          { label: "App name, as the app says", value: name, testId: "consent-name" },
          ...(official ? [{ label: "Known app", value: official, testId: "consent-known" }] : []),
          { label: "It will send you back to", value: host, mono: true, testId: "consent-host" },
        ]} />}
        <SettingsSection columns="single" divided title="What this app can do">
          <ul className="list-disc space-y-1 pl-4 text-sm">
            <li>Look at your service plans, songs, timer status and connections.</li>
            {(request ? (request.scope_requested === "propose" && scope === "propose") : true) && <li>Change your setup at once, but only while Allow MCP actions is on (it is off unless you switched it on).</li>}
            <li>It can never switch Allow MCP actions on itself, change what is live, or run your show.</li>
          </ul>
          {request?.scope_requested === "propose" ? <Field label="Access to give it" hint={<span data-testid="consent-access-words">{ACCESS_WORDS[scope]}.</span>}>
            <Select disabled={busy} value={scope} onChange={(e) => setScope(e.target.value === "read" ? "read" : "propose")}>
              <option value="propose">{ACCESS_WORDS.propose}</option><option value="read">{ACCESS_WORDS.read}</option>
            </Select>
          </Field> : request ? <SectionNotice tone="info" variant="line" quiet>The app asked only to look. {ACCESS_WORDS.read}.</SectionNotice> : null}
        </SettingsSection>
        <SectionNotice tone="info" variant="line">Only continue if you just started this from {official ?? "the app"}. Not you? Choose Don&apos;t allow.</SectionNotice>
        {error && <SectionNotice tone="danger" variant="line" role="alert">{error}</SectionNotice>}
        <ActionRow>
          <ReasonButton reason={reason} size="touch" type="button" variant="secondary" onClick={() => void answer(false)}>Don&apos;t allow</ReasonButton>
          <ReasonButton reason={reason} size="touch" type="button" variant="primary" onClick={() => void answer(true)}>Allow</ReasonButton>
        </ActionRow>
      </div>}
    </Panel>
  </main>;
}
