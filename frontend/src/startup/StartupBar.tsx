import type { CSSProperties } from "react";

import type { StartupProgressView } from "./startupProgress";

/**
 * The desktop startup bar (blue pixel bar; red when slow or failed). The app's loading screen and the gallery draw this same one.
 * Under 1024 px the app shows a spinner instead and hides the bar visually; the gallery passes `showAtAnyWidth` so the bar can be judged at any width.
 */
export function StartupBar({ progress, showAtAnyWidth = false }: { progress: StartupProgressView; showAtAnyWidth?: boolean }) {
  return (
    <div
      aria-label="StagePilot startup progress"
      aria-valuemax={100}
      aria-valuemin={1}
      aria-valuenow={Math.round(progress.value)}
      aria-valuetext={progress.valueText}
      className={`loading-progress-track loading-progress-track--${progress.tone} ${showAtAnyWidth ? "" : "loading-progress-track--desktop-only"} mx-auto mt-10 w-full max-w-xl`}
      role="progressbar"
    >
      <div
        className={`loading-progress-fill ${progress.moving ? "loading-progress-fill--moving" : ""}`}
        style={{ "--progress": progress.value / 100 } as CSSProperties}
      >
        <span className="loading-progress-scan" />
      </div>
    </div>
  );
}
