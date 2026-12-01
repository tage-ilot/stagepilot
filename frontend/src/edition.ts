/**
 * Which edition of StagePilot this window belongs to. The Mac App Store edition is the same window built with
 * `VITE_STAGEPILOT_EDITION=mas` (scripts/build_mas.sh): it is sandboxed, updated by the App Store, and asks the person to choose
 * ProPresenter's folder. The direct-download edition (and the browser) leave the variable out.
 */
export const isAppStoreEdition = (env: Record<string, unknown> = import.meta.env): boolean =>
  env.VITE_STAGEPILOT_EDITION === "mas";
