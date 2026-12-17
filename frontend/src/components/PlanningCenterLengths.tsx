import { useEffect, useRef, useState } from "react";
import { chooseLengthCategory, confirmPlanLengths, confirmPlanOrder, getLengthCategories, getUpcomingServicePlans, previewPlanLengths, previewPlanOrder, restorePlanLengths, restorePlanOrder } from "../api";
import { servicesButton } from "./servicesButton";
import { Dialog } from "./ui/Dialog";
import { Switch } from "./ui/Switch";
import { SCAN_PLAYBACK_API, STALE_PLAN_NOTICE, STALE_SETLIST_NOTICE } from "./playbackStatus";
import { LENGTHS_UNTOUCHED, orderReason, planNamedBy, REORDER_TOGGLE_LABEL, STALE, STALE_ORDER_NOTICE } from "./planningCenterOrderWords";
import type { LengthPreview, OrderDone, OrderPreview, PlaybackStatusResponse, PlanningCenterServiceType, UpcomingServicePlans } from "../types";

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
  if (status.lengths_applied) return "Planning Center already has these lengths. Scan the setlist again for new ones.";
  if (!(status.song_lengths ?? []).some(n => n !== null)) return `The scan has no song lengths. Press ${scanLabel} again.`;
  return status.planning_center_update_reason ?? null;
}

const orderWords = (cause: unknown) => { const text = cause instanceof Error ? cause.message : "Services could not complete this change. Try again later."; return STALE.test(text) ? STALE_ORDER_NOTICE : text; };
const orderLine = (done: OrderDone) => ({ text: done.message, alert: done.outcome === "unconfirmed" });

/**
 * "Update Services": the next service plan's song times from Playback, as a preview (every row old → new), Confirm, one result line, Restore.
 * When the plan is not in Playback's order, the dialog also offers (a switch, on) to put it in that order, the same step the AI has; the
 * Reorder is written first, then the times. `canChange` false (a Viewer window) never offers the reorder. `loadPlans` is the list of services the plan is found in.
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
  const main = useRef<HTMLButtonElement>(null);
  const arrow = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const generation = useRef(0);
  const returnFocus = useRef<"arrow" | "main" | null>(null);
  // Restore focus only once the dialog has unmounted and the button is enabled again; asking earlier is ignored by the open dialog.
  useEffect(() => { if (!busy && !preview && returnFocus.current) { (returnFocus.current === "arrow" ? arrow : main).current?.focus(); returnFocus.current = null; } }, [busy, open, preview]);
  const reason = lengthUpdateReason(status, scanLabel);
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
  // The plan the times preview names, found by category, date and title. Whatever goes wrong here, the person is told nothing: there is no switch.
  const lookUpOrder = async (current: number, shown: LengthPreview) => {
    if (!canChange || orderReason(status, scanLabel)) return;
    try {
      const typeId = selected ?? fallbackServiceTypeId;
      if (!typeId) return;
      const plan = planNamedBy((await (loadPlans ?? getUpcomingServicePlans)()).plans, typeId, shown.plan_date, shown.plan_title);
      if (!plan || current !== generation.current) return;
      const next = await previewPlanOrder({ plan_id: plan.id, expected_date: plan.date, expected_service_type: plan.service_type_name, ...(plan.title.length <= 120 ? { expected_title: plan.title } : {}), match: "playback_order" });
      if (current === generation.current) setOrder(next);
    } catch { /* no order answer: no switch */ }
  };
  const showPreview = () => void run(async () => {
    const current = generation.current;
    setOrder(null); setReorder(true); setOrderResult(null);
    const next = await previewPlanLengths();
    if (current === generation.current) { setPreview(next); void lookUpOrder(current, next); }
  });
  // Only a plan that is not in Playback's order gets the switch.
  const moving = canChange && !orderReason(status, scanLabel) && preview && order && order.moved > 0 ? order.items.filter(r => r.from !== r.to) : null;
  const withOrder = moving !== null && reorder;
  const hasTimes = !!preview?.items.some(r => r.status === "updated");
  // The order first (the times are written by item, so a new order does not touch them; the other way round, the order's preview would be stale).
  const confirm = () => void run(async () => {
    if (!preview) return;
    if (!withOrder) { accept(await confirmPlanLengths(preview.token)); close(); return; }
    // Both previews are single use: whatever happens next, they are spent and the dialog closes.
    try {
      let done: OrderDone;
      try { done = await confirmPlanOrder(order!.token); } catch (cause) { setOrderResult({ text: `${orderWords(cause)} Nothing was changed.`, alert: true }); return; }
      setOrderUndo(done.outcome === "done" || done.outcome === "unconfirmed");
      if (done.outcome === "skipped" || done.outcome === "unconfirmed") { setOrderResult({ text: `${done.message} ${LENGTHS_UNTOUCHED}`, alert: true }); return; }
      setOrderResult(orderLine(done));
      if (!hasTimes) return;
      try { accept(await confirmPlanLengths(preview.token)); } catch (cause) {
        const text = cause instanceof Error ? cause.message : "Services could not complete this change. Try again later.";
        throw new Error(`${text} ${done.outcome === "done" ? "The order was changed, but the song times were not. Restore Services puts the order back." : LENGTHS_UNTOUCHED}`);
      }
    } finally { close(); }
  });
  // ONE Restore puts back everything the last Update Services changed: the song times (written last) and then the order, each on its own;
  // a part that cannot be put back is named with its reason and the other part is still put back.
  const restoreAll = () => void run(async () => {
    const problems: string[] = [];
    if (undo) {
      try { accept(await restorePlanLengths()); } catch (cause) { problems.push(`The song times were not put back: ${cause instanceof Error ? cause.message : "Services could not complete this change. Try again later."}`); }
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
    {(result || status.planning_center_lengths?.message) && <p role="status" className="break-words text-sm text-ink-body">{result || status.planning_center_lengths?.message}</p>}
    {(undo || (canChange && orderUndo)) && <button className={button} disabled={busy || status.playing || status.discovery === "running" || !status.planning_center_connected} onClick={restoreAll}>Restore Services</button>}
    <Dialog
      open={!!preview}
      dismissible={!busy}
      onClose={close}
      title="Update Services?"
      description={preview ? `${preview.category} · ${preview.plan_title} · ${preview.plan_date}` : undefined}
      actions={preview && <>
        {(hasTimes || withOrder) && <button className={button} disabled={busy || !!reason} onClick={confirm}>Update Services</button>}
        <button className={button} disabled={busy} onClick={close}>Cancel</button>
      </>}
    >{preview && <>
      <ul className="divide-y divide-edge-subtle text-sm text-ink-body">{preview.items.map(r => <li key={r.item_id} className="break-words py-2"><strong>{r.title}</strong> {r.status === "skipped" ? `No change — ${r.reason}` : `${duration(r.old_length)} → ${duration(r.new_length)}`}</li>)}</ul>
      {preview.message && <p className="text-sm text-ink-body">{preview.message}</p>}
      {moving && order && <div className="space-y-2 border-t border-edge-subtle pt-2">
        <Switch label={REORDER_TOGGLE_LABEL} checked={reorder} disabled={busy} onChange={e => setReorder(e.target.checked)} />
        <p className="break-words text-sm text-ink-body">{order.moved} of {order.items.length} items move.{!hasTimes && reorder ? " No song time changes, so only the order is written." : ""}</p>
        <ol className="max-h-[30vh] divide-y divide-edge-subtle overflow-y-auto text-sm text-ink-body">{moving.map(r => <li key={r.id} className="break-words py-2"><strong>{r.title}</strong> Moves from {r.from} to {r.to}</li>)}</ol>
      </div>}
      {error && <p role="alert" className="text-sm text-danger-text">{error}</p>}
    </>}</Dialog>
  </div>;
}
