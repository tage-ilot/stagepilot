import { useEffect, useRef, useState } from "react";
import { chooseLengthCategory, confirmPlanOrder, getLengthCategories, getUpcomingServicePlans, previewPlanOrder, restorePlanOrder } from "../api";
import { Dialog } from "./ui/Dialog";
import { ReasonWrap } from "./sections";
import { servicesButton as button } from "./servicesButton";
import { ORDER_CONFIRM, ORDER_HINT, ORDER_LABEL, orderReason, STALE, STALE_ORDER_NOTICE } from "./planningCenterOrderWords";
import type { OrderDone, OrderPreview, PlaybackStatusResponse, PlanningCenterServiceType } from "../types";

/**
 * "Reorder Services": put the next service plan of the chosen category in Playback's order, the same steps as Update Services:
 * the category, a read-only preview (every item's place before and after), Confirm, a result line, Restore.
 * A Viewer window (`canChange` false) draws nothing. The plan is named by its id, date, service type and title, so the server
 * only ever changes that one plan.
 */
export function PlanningCenterOrder({ status, onStatus, scanLabel, canChange = true, fallbackServiceTypeId = null }: { status: PlaybackStatusResponse; onStatus?: (status: PlaybackStatusResponse) => void; scanLabel?: string; canChange?: boolean; fallbackServiceTypeId?: string | null }) {
  const [categories, setCategories] = useState<PlanningCenterServiceType[]>([]);
  const [open, setOpen] = useState(false);
  const [selected, setSelected] = useState(status.planning_center_update_service_type_id);
  const [preview, setPreview] = useState<OrderPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<{ text: string; alert: boolean } | null>(null);
  const [undo, setUndo] = useState(false);
  const main = useRef<HTMLButtonElement>(null);
  const arrow = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const generation = useRef(0);
  const returnFocus = useRef<"arrow" | "main" | null>(null);
  // Restore focus only once the dialog has unmounted and the button is enabled again; asking earlier is ignored by the open dialog.
  useEffect(() => { if (!busy && !preview && returnFocus.current) { (returnFocus.current === "arrow" ? arrow : main).current?.focus(); returnFocus.current = null; } }, [busy, open, preview]);
  const reason = orderReason(status, scanLabel);
  const fingerprint = `${status.captured_at}|${status.stale}|${status.plan_changed ?? false}|${status.discovery}|${status.playing}|${status.planning_center_connected}`;
  useEffect(() => { generation.current++; setPreview(null); }, [fingerprint]);
  useEffect(() => () => { generation.current++; }, []);
  useEffect(() => setSelected(status.planning_center_update_service_type_id), [status.planning_center_update_service_type_id]);
  useEffect(() => { if (open) menu.current?.querySelector<HTMLButtonElement>("button")?.focus(); }, [open, categories]);
  useEffect(() => {
    if (!open) return;
    const outside = (e: PointerEvent) => { if (!menu.current?.contains(e.target as Node) && !arrow.current?.contains(e.target as Node)) setOpen(false); };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);
  if (!canChange) return null;

  const close = () => { returnFocus.current = "main"; setPreview(null); };
  const fail = (cause: unknown) => {
    const text = cause instanceof Error ? cause.message : "Services could not complete this change. Try again later.";
    setError(STALE.test(text) ? STALE_ORDER_NOTICE : text);
  };
  const run = async (action: () => Promise<void>) => {
    if (busy) return;
    setBusy(true); setError(null);
    try { await action(); } catch (cause) { fail(cause); }
    finally { setBusy(false); }
  };
  // The next upcoming plan of the chosen category, named by id, date, service type and title (a title over the server's 120 characters is left out: id, date and type still name it).
  const showPreview = () => void run(async () => {
    const current = generation.current;
    setResult(null);
    const typeId = selected ?? fallbackServiceTypeId;
    if (!typeId) throw new Error("Choose a service plan category first.");
    const plans = (await getUpcomingServicePlans()).plans.filter(p => p.service_type_id === typeId).sort((a, b) => a.date.localeCompare(b.date));
    const plan = plans[0];
    if (!plan) throw new Error("No upcoming plan in this category.");
    const next = await previewPlanOrder({ plan_id: plan.id, expected_date: plan.date, expected_service_type: plan.service_type_name, ...(plan.title.length <= 120 ? { expected_title: plan.title } : {}), match: "playback_order" });
    if (current === generation.current) setPreview(next);
  });
  const finished = (done: OrderDone) => ({ text: done.message, alert: done.outcome === "unconfirmed" });
  const confirm = () => void run(async () => {
    if (!preview) return;
    // The preview is single use: whatever the answer, it is spent and the dialog closes.
    try {
      const done = await confirmPlanOrder(preview.token);
      setResult(finished(done)); setUndo(done.outcome === "done" || done.outcome === "unconfirmed");
    } finally { close(); }
  });
  const restore = () => void run(async () => {
    const { results } = await restorePlanOrder();
    const last = results[results.length - 1];
    setResult(last ? finished(last) : null); setUndo(false);
  });
  const nothingToChange = preview !== null && preview.moved === 0;
  return <div className="min-w-0 space-y-2" aria-label="Services song order" role="group">
    <div className="relative flex w-fit max-w-full">
      <ReasonWrap reason={reason}>{describedBy => <button ref={main} className={`${button} rounded-r-none`} disabled={!!reason || busy} aria-disabled={!!reason || busy} aria-describedby={describedBy} onClick={showPreview}>{ORDER_LABEL}</button>}</ReasonWrap>
      <button ref={arrow} className={`${button} rounded-l-none border-l-0 coarse:min-w-ds-touch-target`} aria-label="Choose service plan category for the order" aria-haspopup="menu" aria-expanded={open} disabled={!status.planning_center_connected || busy || status.discovery === "running"} onKeyDown={e => { if (e.key === "ArrowDown") { e.preventDefault(); arrow.current?.click(); } }} onClick={() => void run(async () => { if (open) { setOpen(false); return; } setCategories(await getLengthCategories()); setOpen(true); })}>▾</button>
      {open && <div ref={menu} role="menu" aria-label="Service plan categories" className="absolute left-0 top-full z-20 mt-1 w-64 max-w-full rounded-ds-lg border border-edge-medium bg-surface-950 p-1 shadow-elevation-overlay" onKeyDown={e => {
        const items = [...menu.current!.querySelectorAll<HTMLButtonElement>("button")];
        const index = items.indexOf(document.activeElement as HTMLButtonElement);
        if (e.key === "Escape") { e.preventDefault(); setOpen(false); arrow.current?.focus(); }
        else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) { e.preventDefault(); items[e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : (index + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus(); }
        else if (e.key === "Tab") setOpen(false);
      }}>{categories.map(c => <button key={c.id} role="menuitemradio" aria-checked={selected === c.id} tabIndex={-1} className="block min-h-ds-touch-target w-full touch-manipulation break-words rounded-ds-lg p-2 text-left text-sm text-ink can-hover:bg-integration-services-soft/20 focus:bg-integration-services-soft/20" onClick={() => void run(async () => { const next = await chooseLengthCategory(c.id); setSelected(c.id); setPreview(null); onStatus?.(next); setOpen(false); returnFocus.current = "arrow"; })}>{selected === c.id ? "✓ " : ""}{c.name}</button>)}</div>}
    </div>
    <p className="break-words text-xs text-ink-muted">{busy ? "Please wait…" : reason ?? ORDER_HINT}</p>
    {error && <p role="alert" className="break-words text-sm text-danger-text">{error}</p>}
    {result && <p role={result.alert ? "alert" : "status"} className="break-words text-sm text-ink-body">{result.text}</p>}
    {undo && <button className={button} disabled={busy || status.playing || !status.planning_center_connected} onClick={restore}>Restore Services order</button>}
    <Dialog
      open={!!preview}
      dismissible={!busy}
      onClose={close}
      title={`${ORDER_LABEL}?`}
      description={preview?.plan}
      actions={preview && <>
        {!nothingToChange && <button className={button} disabled={busy || !!reason} onClick={confirm}>{ORDER_CONFIRM}</button>}
        <button className={button} disabled={busy} onClick={close}>Cancel</button>
      </>}
    >{preview && <>
      {nothingToChange ? <p className="text-sm text-ink-body">Planning Center already matches Playback.</p> : <>
        <p className="text-sm text-ink-body">{preview.moved} of {preview.items.length} items move. {preview.note}</p>
        <ol className="max-h-[50vh] divide-y divide-edge-subtle overflow-y-auto text-sm text-ink-body">{preview.items.map(r => <li key={r.id} className="break-words py-2"><strong>{r.title}</strong> {r.from === r.to ? `Stays at ${r.to}` : `Moves from ${r.from} to ${r.to}`}</li>)}</ol>
      </>}
    </>}</Dialog>
  </div>;
}
