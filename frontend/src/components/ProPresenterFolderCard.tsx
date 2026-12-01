import { useState } from "react";

import { putProPresenterFolder } from "../api";
import { chooseProPresenterFolder, desktopErrorWords } from "../desktop";
import { isAppStoreEdition } from "../edition";
import type { ProPresenterLinkController } from "../hooks/useProPresenterLink";
import { ActionButton, ActionRow, SectionNotice } from "./sections";

export const CHOOSE_FOLDER = "Choose the ProPresenter folder";
export const FOLDER_NOT_CHOSEN = "No folder chosen yet. StagePilot reads your songs from the folder you choose.";
export const FOLDER_LOST = "StagePilot can no longer open the ProPresenter folder. Choose it again.";

/** Whether the person has something to do here: the App Store edition, ProPresenter on this computer, and no folder StagePilot can open. */
export function folderNeedsChoice(link: ProPresenterLinkController | undefined): boolean {
  const access = link?.status?.folder_access;
  return isAppStoreEdition() && (access === "not_chosen" || access === "lost");
}

/**
 * **Choose the ProPresenter folder** (Mac App Store edition only). The sandbox lets StagePilot open only a folder the person chose in
 * the system's open dialog, so the Presenter Link asks for it once; the choice is remembered. Three states, in plain words: not chosen,
 * chosen (with the folder's name) and lost (macOS no longer lets StagePilot open it). Draws nothing in the direct-download edition, on
 * another computer's helper, or while no ProPresenter computer is saved.
 */
export function ProPresenterFolderCard({ link }: { link?: ProPresenterLinkController }) {
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const access = link?.status?.folder_access;
  if (!link || !isAppStoreEdition() || !access) return null;

  const choose = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const chosen = await chooseProPresenterFolder();
      if (chosen) {
        await putProPresenterFolder(chosen);
        link.check();
      }
    } catch (cause) {
      setProblem(desktopErrorWords(cause, "StagePilot could not use that folder."));
    } finally {
      setBusy(false);
    }
  };

  const words = access === "chosen" ? `Chosen: ${link.status?.data_folder ?? "the folder you picked"}` : access === "lost" ? FOLDER_LOST : FOLDER_NOT_CHOSEN;
  return (
    <div className="flex flex-col gap-2" data-folder-access={access} data-testid="propresenter-folder-card">
      <ActionRow align="center">
        <ActionButton busy={busy} busyLabel="Waiting for your choice…" label={CHOOSE_FOLDER} onClick={() => void choose()} tone="presentation" variant={access === "chosen" ? "secondary" : "primary"} />
        <span className="text-sm text-ink-muted" data-testid="propresenter-folder-words">{words}</span>
      </ActionRow>
      {problem && <SectionNotice tone="danger"><span data-testid="propresenter-folder-problem">{problem}</span></SectionNotice>}
    </div>
  );
}
