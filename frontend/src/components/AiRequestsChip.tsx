import { forwardRef } from "react";
import { cx } from "./ui/cx";

// Same dark well, pixel words and attention outline as HeaderStatusChip. A separate
// button (not a system fault) that keeps a full touch target on narrow windows.
export const AiRequestsChip = forwardRef<HTMLButtonElement, { pending: number; open: boolean; onClick: () => void }>(function AiRequestsChip({ pending, open, onClick }, ref) {
  return <button ref={ref} type="button" aria-expanded={open} aria-controls={open ? "ai-requests" : undefined} onClick={onClick}
    className={cx("min-h-ds-touch-target shrink-0 rounded-full border bg-surface-950 px-3 font-pixel text-type-body-sm tabular-nums",
      pending ? "border-danger-edge text-danger-pill" : "border-edge-medium text-ink-body")}>
    AI requests · {pending}
  </button>;
});
