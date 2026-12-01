import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  choose: vi.fn(),
  put: vi.fn(),
}));

vi.mock("../desktop", async () => ({
  ...(await vi.importActual<object>("../desktop")),
  chooseProPresenterFolder: mocks.choose,
}));
vi.mock("../api", async () => ({
  ...(await vi.importActual<object>("../api")),
  putProPresenterFolder: mocks.put,
}));

import { linkController, localStatus } from "../test/propresenterLinkFixtures";
import { CHOOSE_FOLDER, FOLDER_LOST, FOLDER_NOT_CHOSEN, folderNeedsChoice, ProPresenterFolderCard } from "./ProPresenterFolderCard";

const appStore = () => vi.stubEnv("VITE_STAGEPILOT_EDITION", "mas");

describe("Choose the ProPresenter folder", () => {
  beforeEach(() => {
    mocks.choose.mockReset();
    mocks.put.mockReset().mockResolvedValue({ ok: true });
  });
  afterEach(() => vi.unstubAllEnvs());

  it("draws nothing in the direct-download edition, whatever the status says", () => {
    const { container } = render(<ProPresenterFolderCard link={linkController(localStatus({ folder_access: "not_chosen" }))} />);
    expect(container).toBeEmptyDOMElement();
    expect(folderNeedsChoice(linkController(localStatus({ folder_access: "lost" })))).toBe(false);
  });

  it("draws nothing for another computer's helper (no folder_access in its answer) and with no answer yet", () => {
    appStore();
    expect(render(<ProPresenterFolderCard link={linkController(localStatus())} />).container).toBeEmptyDOMElement();
    expect(render(<ProPresenterFolderCard link={linkController(null)} />).container).toBeEmptyDOMElement();
    expect(render(<ProPresenterFolderCard />).container).toBeEmptyDOMElement();
  });

  it("says in plain words that no folder is chosen, and that access was lost", () => {
    appStore();
    const first = render(<ProPresenterFolderCard link={linkController(localStatus({ folder_access: "not_chosen" }))} />);
    expect(screen.getByRole("button", { name: CHOOSE_FOLDER })).toBeEnabled();
    expect(screen.getByTestId("propresenter-folder-words")).toHaveTextContent(FOLDER_NOT_CHOSEN);
    expect(folderNeedsChoice(linkController(localStatus({ folder_access: "not_chosen" })))).toBe(true);
    first.unmount();
    render(<ProPresenterFolderCard link={linkController(localStatus({ folder_access: "lost" }))} />);
    expect(screen.getByTestId("propresenter-folder-words")).toHaveTextContent(FOLDER_LOST);
    expect(folderNeedsChoice(linkController(localStatus({ folder_access: "lost" })))).toBe(true);
  });

  it("shows the chosen folder and asks for nothing", () => {
    appStore();
    render(<ProPresenterFolderCard link={linkController(localStatus({ folder_access: "chosen", data_folder: "/Volumes/Church/ProPresenter" }))} />);
    expect(screen.getByTestId("propresenter-folder-words")).toHaveTextContent("Chosen: /Volumes/Church/ProPresenter");
    expect(folderNeedsChoice(linkController(localStatus({ folder_access: "chosen" })))).toBe(false);
  });

  it("saves what the dialog returned and looks again", async () => {
    appStore();
    const link = linkController(localStatus({ folder_access: "not_chosen" }));
    mocks.choose.mockResolvedValue({ path: "/Users/x/ProPresenter", bookmark: "QUJD" });
    render(<ProPresenterFolderCard link={link} />);
    fireEvent.click(screen.getByRole("button", { name: CHOOSE_FOLDER }));
    await waitFor(() => expect(link.check).toHaveBeenCalledTimes(1));
    expect(mocks.put).toHaveBeenCalledWith({ path: "/Users/x/ProPresenter", bookmark: "QUJD" });
  });

  it("does nothing when the dialog is closed", async () => {
    appStore();
    const link = linkController(localStatus({ folder_access: "not_chosen" }));
    mocks.choose.mockResolvedValue(null);
    render(<ProPresenterFolderCard link={link} />);
    fireEvent.click(screen.getByRole("button", { name: CHOOSE_FOLDER }));
    await waitFor(() => expect(mocks.choose).toHaveBeenCalled());
    expect(mocks.put).not.toHaveBeenCalled();
    expect(link.check).not.toHaveBeenCalled();
    expect(screen.queryByTestId("propresenter-folder-problem")).toBeNull();
  });

  it("says why when the folder could not be used", async () => {
    appStore();
    const link = linkController(localStatus({ folder_access: "not_chosen" }));
    mocks.choose.mockRejectedValue("macOS would not remember that folder: no.");
    render(<ProPresenterFolderCard link={link} />);
    fireEvent.click(screen.getByRole("button", { name: CHOOSE_FOLDER }));
    expect(await screen.findByTestId("propresenter-folder-problem")).toHaveTextContent("macOS would not remember that folder: no.");
    expect(link.check).not.toHaveBeenCalled();
  });
});
