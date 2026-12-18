import { useEffect, useRef, useState } from "react";
import { chooseLengthCategory, confirmPlanLengths, confirmPlanOrder, confirmPlanTitles, getLengthCategories, getUpcomingServicePlans, previewPlanLengths, previewPlanOrder, previewPlanTitles, restorePlanLengths, restorePlanOrder, restorePlanTitles } from "../api";
import { servicesButton } from "./servicesButton";
import { Dialog } from "./ui/Dialog";
import { Switch } from "./ui/Switch";
import { SCAN_PLAYBACK_API, STALE_PLAN_NOTICE, STALE_SETLIST_NOTICE } from "./playbackStatus";
import { LENGTHS_UNTOUCHED, NAMES_UNTOUCHED, orderReason, planNamedBy, REORDER_TOGGLE_LABEL, STALE, STALE_ORDER_NOTICE, TITLES_TOGGLE_LABEL } from "./planningCenterOrderWords";
import type { LengthPreview, OrderDone, OrderPreview, PlaybackStatusResponse, PlanningCenterServiceType, TitleDone, TitlePreview, UpcomingServicePlans } from "../types";

const button = servicesButton;
const duration = (n: number | null) => n === null ? "Unknown" : `${Math.floor(n / 60)}:${String(n % 60).padStart(2, "0")}`;
/** `scanLabel`: the words of the Song order section's one scan button (Scan Playback API or Scan Playback Library), so the reason names it. */
export function lengthUpdateReason(status: PlaybackStatusResponse, scanLabel: string = SCAN_PLAYBACK_API): string | null {
  if (!status.planning_center_connected) return "Connect Services first.";
  if (status.playing) return "Stop Playback first.";
  if (status.discovery === "failed") return `The song scan failed or was cancelled. Press ${scanLabel} again.`;
  if (status.discovery === "running") return "Wait for the song scan to finish.";
  if (!status.captured_at || !status.song_order.length) return `Press ${scanLabel} first to read the lengths from Playback.`;
  if (status.stale) return STALE_SETLIST_NOTICE;
  if (status.plan_changed) return STALE_PLAN_NOTICE;
  return status.planning_center_update_reason && !LENGTHS_ONLY.test(status.planning_center_update_reason) ? status.planning_center_update_reason : null;
}
/** The server's two reasons that only mean "there are no song times to write" (done already; none in the scan): they no longer grey out Update Services. */
const LENGTHS_ONLY = /already has these lengths|scan has no song lengths/i;
/**
 * Why there are no song times to write although the window may open (the order and the song names can still be changed), or null. The dialog says it plainly
 * and the times are never written then; every other reason still greys out Update Services (`lengthUpdateReason`).
 */
export function lengthsNote(status: PlaybackStatusResponse, scanLabel: string = SCAN_PLAYBACK_API): string | null {
  if (status.lengths_applied) return `Planning Center already has these lengths. Scan the setlist again for new ones.`;
  if (!(status.song_lengths ?? []).some(n => n !== null)) return `There are no song lengths in the scan. Press ${scanLabel} again for new ones.`;
  return null;
}

const orderWords = (cause: unknown) => { const text = cause instanceof Error ? cause.message : "Services could not complete this change. Try again later."; return STALE.test(text) ? STALE_ORDER_NOTICE : text; };
const orderLine = (done: OrderDone) => ({ text: done.message, alert: done.outcome === "unconfirmed" });
// Planning Center keeping the song's own name is said in an alert: something that was asked for did not happen.
const namesLine = (done: TitleDone) => ({ text: done.message, alert: done.outcome === "unconfirmed" || done.outcome === "unchanged" });

/**
 * "Update Services": the next service plan's song times from Playback, as a preview (every row old → new), Confirm, one result line, Restore.
 * When the plan is not in Playback's order, the dialog also offers (a switch, on) to put it in that order, the same step the AI has; the
 * Reorder is written first. When Planning Center names a song differently from Playback, a second switch (off) offers to change those names to
 * Playback's; they are written second and the times last. `canChange` false (a Viewer window) never offers the reorder. `loadPlans` is the list of services the plan is found in.
 */
export function PlanningCenterLengths({ status, onStatus, scanLabel, canChange = true, fallbackServiceTypeId = null, loadPlans }: { status: PlaybackStatusResponse; onStatus?: (status: PlaybackStatusResponse) => void; scanLabel?: string; canChange?: boolean; fallbackServiceTypeId?: string | null; loadPlans?: () => Promise<UpcomingServicePlans> }) {
  const [categories, setCategories] = useState<PlanningCenterServiceType[]>([]);
  const [open, setOpen] = useState(false);
  const [selected, setSelected] = useState(status.planning_center_update_service_type_id);
  const [preview, setPreview] = useState<LengthPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<string | null>(null);
  const [undo, setUndo] = useState(status.planning_center_undo_available ?? false);
  // The order of the same plan: asked after the preview is drawn, and only ever added to it (a failed or empty answer adds nothing).
  const [order, setOrder] = useState<OrderPreview | null>(null);
  const [reorder, setReorder] = useState(true);
  const [orderResult, setOrderResult] = useState<{ text: string; alert: boolean } | null>(null);
  const [orderUndo, setOrderUndo] = useState(false);
  // The song names of the same plan: the same rule, a switch that starts off.
  const [names, setNames] = useState<TitlePreview | null>(null);
  const [rename, setRename] = useState(false);
  const [namesResult, setNamesResult] = useState<{ text: string; alert: boolean } | null>(null);
  const [namesUndo, setNamesUndo] = useState(false);
  // True once the order and names answers are in (or will never come): only then can the dialog say there is nothing to do.
  const [settled, setSettled] = useState(false);
  const main = useRef<HTMLButtonElement>(null);
  const arrow = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const generation = useRef(0);
  const returnFocus = useRef<"arrow" | "main" | null>(null);
  // Restore focus only once the dialog has unmounted and the button is enabled again; asking earlier is ignored by the open dialog.
  useEffect(() => { if (!busy && !preview && returnFocus.current) { (returnFocus.current === "arrow" ? arrow : main).current?.focus(); returnFocus.current = null; } }, [busy, open, preview]);
  const reason = lengthUpdateReason(status, scanLabel);
  const timesNote = lengthsNote(status, scanLabel);
  const fingerprint = `${status.captured_at}|${status.stale}|${status.plan_changed ?? false}|${status.lengths_applied ?? false}|${status.discovery}|${status.playing}|${status.planning_center_connected}`;
  useEffect(() => { generation.current++; setPreview(null); }, [fingerprint]);
  useEffect(() => () => { generation.current++; }, []);
  useEffect(() => setSelected(status.planning_center_update_service_type_id), [status.planning_center_update_service_type_id]);
  useEffect(() => setUndo(status.planning_center_undo_available ?? false), [status.planning_center_undo_available]);
  useEffect(() => { if (open) menu.current?.querySelector<HTMLButtonElement>("button")?.focus(); }, [open, categories]);
  useEffect(() => {
    if (!open) return;
    const outside = (e: PointerEvent) => { if (!menu.current?.contains(e.target as Node) && !arrow.current?.contains(e.target as Node)) setOpen(false); };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);
  const close = () => { returnFocus.current = "main"; setPreview(null); };
  const run = async (action: () => Promise<void>) => {
    if (busy) return;
    setBusy(true); setError(null);
    try { await action(); } catch (cause) { setError(cause instanceof Error ? cause.message : "Services could not complete this change. Try again later."); }
    finally { setBusy(false); }
  };
  const accept = (next: PlaybackStatusResponse) => { setResult(next.planning_center_lengths?.message ?? null); setUndo(next.planning_center_undo_available ?? false); onStatus?.(next); };
  // The plan the times preview names, found by category, date and title; then its order and its song names are asked, each on its own.
  // Whatever goes wrong here, the person is told nothing: there is no switch.
  const lookUpExtras = async (current: number, shown: LengthPreview) => {
    try { await lookUpSwitches(current, shown); } finally { if (current === generation.current) setSettled(true); }
  };
  const lookUpSwitches = async (current: number, shown: LengthPreview) => {
    if (!canChange || orderReason(status, scanLabel)) return;
    try {
      const typeId = selected ?? fallbackServiceTypeId;
      if (!typeId) return;
      const plan = planNamedBy((await (loadPlans ?? getUpcomingServicePlans)()).plans, typeId, shown.plan_date, shown.plan_title);
      if (!plan || current !== generation.current) return;
      const named = { plan_id: plan.id, expected_date: plan.date, expected_service_type: plan.service_type_name, ...(plan.title.length <= 120 ? { expected_title: plan.title } : {}) };
      // Each answer on its own: one that fails or is empty adds nothing and never hides the other.
      const ask = async <T,>(call: () => Promise<T>, keep: (answer: T) => void) => { try { const answer = await call(); if (current === generation.current) keep(answer); } catch { /* no answer: no switch */ } };
      await Promise.all([ask(() => previewPlanOrder({ ...named, match: "playback_order" }), setOrder), ask(() => previewPlanTitles(named), setNames)]);
    } catch { /* no plan: no switches */ }
  };
  const showPreview = () => void run(async () => {
    const current = generation.current;
    setOrder(null); setReorder(true); setOrderResult(null);
    setNames(null); setRename(false); setNamesResult(null); setSettled(false);
    const next = await previewPlanLengths();
    if (current === generation.current) { setPreview(next); void lookUpExtras(current, next); }
  });
  // Only a plan that is not in Playback's order gets the switch.
  const moving = canChange && !orderReason(status, scanLabel) && preview && order && order.moved > 0 ? order.items.filter(r => r.from !== r.to) : null;
  const withOrder = moving !== null && reorder;
  // Only a plan with a song named differently from Playback gets the second switch.
  const renaming = canChange && !orderReason(status, scanLabel) && preview && names && names.count > 0 ? names.items : null;
  const withNames = renaming !== null && rename;
  const hasTimes = !timesNote && !!preview?.items.some(r => r.status === "updated");
  // What the press writes when there are no new song times, in the words of the line under the switch.
  const onlyWrites = !hasTimes && (withOrder || withNames) ? `No song time changes, so only ${[withOrder && "the order", withNames && "the song names"].filter(Boolean).join(" and ")} ${withNames ? "are" : "is"} written.` : "";
  // The order first (the times are written by item, so a new order does not touch them; the other way round, the order's preview would be stale), then the
  // names (their check covers each item's id and name only, so the order and the times written around them do not make it stale), then the times.
  const confirm = () => void run(async () => {
    if (!preview) return;
    if (!withOrder && !withNames) { accept(await confirmPlanLengths(preview.token)); close(); return; }
    // Every preview is single use: whatever happens next, they are spent and the dialog closes.
    try {
      let done: OrderDone | null = null;
      if (withOrder) {
        try { done = await confirmPlanOrder(order!.token); } catch (cause) { setOrderResult({ text: `${orderWords(cause)} Nothing was changed.`, alert: true }); return; }
        setOrderUndo(done.outcome === "done" || done.outcome === "unconfirmed");
        if (done.outcome === "skipped" || done.outcome === "unconfirmed") { setOrderResult({ text: `${done.message} ${LENGTHS_UNTOUCHED}${withNames ? ` ${NAMES_UNTOUCHED}` : ""}`, alert: true }); return; }
        setOrderResult(orderLine(done));
      }
      // A names step that fails, or that Planning Center answers by keeping the song's own name, never stops the times: they do not depend on it.
      let line: { text: string; alert: boolean } | null = null;
      let namesChanged = false;
      if (withNames) {
        try {
          const named = await confirmPlanTitles(names!.token);
          namesChanged = named.changed > 0; setNamesUndo(namesChanged || named.outcome === "unconfirmed");
          line = namesLine(named);
        } catch (cause) { line = { text: `${orderWords(cause)} ${NAMES_UNTOUCHED}`, alert: true }; }
        setNamesResult(line);
      }
      if (!hasTimes) return;
      try {
        accept(await confirmPlanLengths(preview.token));
        // The names did not go as asked (Planning Center kept the old ones, or the step failed): the times were written all the same, and the line says so.
        if (line?.alert) setNamesResult({ ...line, text: `${line.text} The song times were updated.` });
      } catch (cause) {
        const text = cause instanceof Error ? cause.message : "Services could not complete this change. Try again later.";
        const ordered = done?.outcome === "done";
        const what = ordered && namesChanged ? "The order and the song names were" : ordered ? "The order was" : namesChanged ? "The song names were" : "";
        const back = ordered && namesChanged ? "them" : ordered ? "the order" : "the song names";
        throw new Error(`${text} ${what ? `${what} changed, but the song times were not. Restore Services puts ${back} back.` : LENGTHS_UNTOUCHED}`);
      }
    } finally { close(); }
  });
  // ONE Restore puts back everything the last Update Services changed: the song times (written last), then the song names, then the order, each on its own;
  // a part that cannot be put back is named with its reason and the others are still put back.
  const restoreAll = () => void run(async () => {
    const problems: string[] = [];
    if (undo) {
      try { accept(await restorePlanLengths()); } catch (cause) { problems.push(`The song times were not put back: ${cause instanceof Error ? cause.message : "Services could not complete this change. Try again later."}`); }
    }
    if (canChange && namesUndo) {
      try {
        const { results } = await restorePlanTitles();
        const newest = results[0];
        setNamesResult(newest ? namesLine(newest) : null); setNamesUndo(false);
      } catch (cause) { problems.push(`The song names were not put back: ${orderWords(cause)}`); }
    }
    if (canChange && orderUndo) {
      try {
        const { results } = await restorePlanOrder();
        const newest = results[0];
        setOrderResult(newest ? orderLine(newest) : null); setOrderUndo(false);
      } catch (cause) { problems.push(`The order was not put back: ${orderWords(cause)}`); }
    }
    if (problems.length) throw new Error(problems.join(" "));
  });
  return <div className="min-w-0 space-y-2" aria-label="Services song times" role="group">
    <div className="relative flex w-fit max-w-full">
      <button ref={main} className={`${button} rounded-r-none`} disabled={!!reason || busy} aria-disabled={!!reason || busy} aria-describedby="pc-length-reason" onClick={showPreview}>Update Services</button>
      <button ref={arrow} className={`${button} rounded-l-none border-l-0 coarse:min-w-ds-touch-target`} aria-label="Choose service plan category" aria-haspopup="menu" aria-expanded={open} disabled={!status.planning_center_connected || busy || status.discovery === "running"} onKeyDown={e => { if (e.key === "ArrowDown") { e.preventDefault(); arrow.current?.click(); } }} onClick={() => void run(async () => { if (open) { setOpen(false); return; } setCategories(await getLengthCategories()); setOpen(true); })}>▾</button>
      {open && <div ref={menu} role="menu" aria-label="Service plan categories" className="absolute left-0 top-full z-20 mt-1 w-64 max-w-full rounded-ds-lg border border-edge-medium bg-surface-950 p-1 shadow-elevation-overlay" onKeyDown={e => {
        const items = [...menu.current!.querySelectorAll<HTMLButtonElement>("button")];
        const index = items.indexOf(document.activeElement as HTMLButtonElement);
        if (e.key === "Escape") { e.preventDefault(); setOpen(false); arrow.current?.focus(); }
        else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) { e.preventDefault(); items[e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : (index + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus(); }
        else if (e.key === "Tab") setOpen(false);
      }}>{categories.map(c => <button key={c.id} role="menuitemradio" aria-checked={selected === c.id} tabIndex={-1} className="block min-h-ds-touch-target w-full touch-manipulation break-words rounded-ds-lg p-2 text-left text-sm text-ink can-hover:bg-integration-services-soft/20 focus:bg-integration-services-soft/20" onClick={() => void run(async () => { const next = await chooseLengthCategory(c.id); setSelected(c.id); setPreview(null); onStatus?.(next); setOpen(false); returnFocus.current = "arrow"; })}>{selected === c.id ? "✓ " : ""}{c.name}</button>)}</div>}
    </div>
    <p id="pc-length-reason" className="break-words text-xs text-ink-muted">{busy ? "Please wait…" : reason ?? "Preview the next upcoming service plan before changing its song times."}</p>
    {error && <p role="alert" className="break-words text-sm text-danger-text">{error}</p>}
    {orderResult && <p role={orderResult.alert ? "alert" : "status"} className="break-words text-sm text-ink-body">{orderResult.text}</p>}
    {namesResult && <p role={namesResult.alert ? "alert" : "status"} className="break-words text-sm text-ink-body">{namesResult.text}</p>}
    {(result || status.planning_center_lengths?.message) && <p role="status" className="break-words text-sm text-ink-body">{result || status.planning_center_lengths?.message}</p>}
    {(undo || (canChange && (orderUndo || namesUndo))) && <button className={button} disabled={busy || status.playing || status.discovery === "running" || !status.planning_center_connected} onClick={restoreAll}>Restore Services</button>}
    <Dialog
      open={!!preview}
      dismissible={!busy}
      onClose={close}
      title="Update Services?"
      description={preview ? `${preview.category} · ${preview.plan_title} · ${preview.plan_date}` : undefined}
      actions={preview && <>
        {(hasTimes || withOrder || withNames) && <button className={button} disabled={busy || !!reason} onClick={confirm}>Update Services</button>}
        <button className={button} disabled={busy} onClick={close}>Cancel</button>
      </>}
    >{preview && <>
      {timesNote ? <p className="break-words text-sm text-ink-body">{timesNote}</p> : <ul className="divide-y divide-edge-subtle text-sm text-ink-body">{preview.items.map(r => <li key={r.item_id} className="break-words py-2"><strong>{r.title}</strong> {r.status === "skipped" ? `No change — ${r.reason}` : `${duration(r.old_length)} → ${duration(r.new_length)}`}</li>)}</ul>}
      {!timesNote && preview.message && <p className="text-sm text-ink-body">{preview.message}</p>}
      {moving && order && <div className="space-y-2 border-t border-edge-subtle pt-2">
        <Switch label={REORDER_TOGGLE_LABEL} checked={reorder} disabled={busy} onChange={e => setReorder(e.target.checked)} />
        <p className="break-words text-sm text-ink-body">{order.moved} of {order.items.length} items move.{onlyWrites && withOrder ? ` ${onlyWrites}` : ""}</p>
        <ol className="max-h-[30vh] divide-y divide-edge-subtle overflow-y-auto text-sm text-ink-body">{moving.map(r => <li key={r.id} className="break-words py-2"><strong>{r.title}</strong> Moves from {r.from} to {r.to}</li>)}</ol>
      </div>}
      {renaming && names && <div className="space-y-2 border-t border-edge-subtle pt-2">
        <Switch label={TITLES_TOGGLE_LABEL} checked={rename} disabled={busy} onChange={e => setRename(e.target.checked)} />
        <p className="break-words text-sm text-ink-body">{names.count} song {names.count === 1 ? "name differs" : "names differ"} from Playback.{onlyWrites && !withOrder ? ` ${onlyWrites}` : ""}</p>
        <ul className="max-h-[30vh] divide-y divide-edge-subtle overflow-y-auto text-sm text-ink-body">{renaming.map(r => <li key={r.item_id} className="break-words py-2"><strong>{r.old}</strong> → {r.new}</li>)}</ul>
      </div>}
      {settled && !hasTimes && !moving && !renaming && <p className="text-sm text-ink-body">Nothing to update.</p>}
      {error && <p role="alert" className="text-sm text-danger-text">{error}</p>}
    </>}</Dialog>
  </div>;
}
