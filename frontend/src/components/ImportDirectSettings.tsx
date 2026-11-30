import { isTauri } from "@tauri-apps/api/core";
import { useState } from "react";

import { desktopErrorWords, importDirectSettings } from "../desktop";
import { isAppStoreEdition } from "../edition";
import { Button } from "./ui/Button";

export const IMPORT_SETTINGS = "Import settings from the direct-download StagePilot";

/**
 * Mac App Store edition, Settings: copies the settings and bindings of the direct-download StagePilot into this one. The sandbox cannot
 * see that app's files, so nothing is read on its own: the person presses the button, chooses the folder (or `settings.json`) in the
 * system's open dialog, and only that is read. Passwords and keys live in the Keychain and are not copied. Draws nothing anywhere else.
 */
export function ImportDirectSettings({ reload = () => window.location.reload() }: { reload?: () => void }) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ tone: "ok" | "error"; text: string } | null>(null);
  if (!isAppStoreEdition() || !isTauri()) return null;

  const run = async (file: boolean) => {
    if (busy) return;
    setBusy(true);
    setMessage(null);
    try {
      const done = await importDirectSettings(file);
      if (done) {
        setMessage({ tone: "ok", text: `Imported ${done.copied.join(", ")}. Passwords and keys are not copied: enter them again. StagePilot reloads now.` });
        window.setTimeout(reload, 1500);
      }
    } catch (cause) {
      setMessage({ tone: "error", text: desktopErrorWords(cause, "StagePilot could not import those settings.") });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mt-4 flex flex-wrap items-center gap-3 border-t border-edge-subtle pt-4" data-testid="import-direct-settings">
      <Button disabled={busy} onClick={() => void run(false)} variant="secondary">{busy ? "Importing…" : IMPORT_SETTINGS}</Button>
      <Button disabled={busy} onClick={() => void run(true)} variant="secondary">Choose settings.json instead</Button>
      <p className="text-xs text-ink-muted">
        Opens a dialog: choose the direct-download StagePilot&apos;s folder (press Command-Shift-G and type ~/.config/StagePilot). StagePilot reads only what you choose.
      </p>
      {message && (
        <p aria-live="polite" className={`w-full text-xs ${message.tone === "error" ? "text-danger-text" : "text-integration-backend-text"}`} data-testid="import-direct-message">
          {message.text}
        </p>
      )}
    </div>
  );
}
