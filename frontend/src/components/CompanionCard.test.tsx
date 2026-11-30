import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import * as api from "../api";
import type { CompanionState, CompanionStatus } from "../propresenterLink";
import { linkController, localStatus, presentation } from "../test/propresenterLinkFixtures";
import { ApiError } from "../api";
import { CompanionCard, COMPANION_FALLBACK } from "./CompanionCard";
import { ProPresenterLinkBlock } from "./ProPresenterLinkBlock";

vi.mock("../api", async (original) => ({
  ...(await original<typeof import("../api")>()),
  pairProPresenterCompanion: vi.fn(),
  forgetProPresenterCompanion: vi.fn(),
}));
afterEach(() => vi.clearAllMocks());

const companion = (state: CompanionState, over: Partial<CompanionStatus> = {}): CompanionStatus => ({
  state,
  message: { not_installed: "The Companion is not installed.", not_answering: "The Companion is not running.", needs_pairing: "Pair it again.", outdated: "Update the Companion: this StagePilot needs a newer one.", needs_access: "Allow StagePilot Companion in System Settings.", ready: "The Companion is ready." }[state],
  minimum_version: "0.1.0",
  install_url: "https://example.test/companion",
  ...over,
});
const block = (state: CompanionState) => render(<ProPresenterLinkBlock link={linkController(localStatus({ can_import: false, import_blocker: "The Companion is not installed.", companion: companion(state) }))} propresenter={presentation()} />);

describe("CompanionCard", () => {
  it("not installed: the plain state, the install link, the Pair button and what still works", () => {
    render(<CompanionCard companion={companion("not_installed")} onChanged={() => {}} />);
    expect(screen.getByTestId("companion-state")).toHaveTextContent("The Companion is not installed.");
    expect(screen.getByTestId("companion-install")).toHaveAttribute("href", "https://example.test/companion");
    expect(screen.getByRole("button", { name: "Pair the Companion" })).toBeDisabled();
    expect(screen.getByTestId("companion-fallback")).toHaveTextContent(COMPANION_FALLBACK);
  });

  it("pairs with the typed code, then asks the window to look again; the code is cleared", async () => {
    vi.mocked(api.pairProPresenterCompanion).mockResolvedValue(companion("ready"));
    const changed = vi.fn();
    render(<CompanionCard companion={companion("needs_pairing")} onChanged={changed} />);
    const field = screen.getByLabelText("Code from the Companion window");
    await userEvent.type(field, "49152-secretsecretsecret");
    await userEvent.click(screen.getByRole("button", { name: "Pair the Companion" }));
    expect(api.pairProPresenterCompanion).toHaveBeenCalledWith("49152-secretsecretsecret");
    expect(changed).toHaveBeenCalledTimes(1);
    expect(field).toHaveValue("");
  });

  it("a code the Companion refuses says why and is not a dead end", async () => {
    vi.mocked(api.pairProPresenterCompanion).mockRejectedValue(new ApiError("The Companion did not accept that code. Copy the newest code from its window.", 422));
    const changed = vi.fn();
    render(<CompanionCard companion={companion("needs_pairing")} onChanged={changed} />);
    await userEvent.type(screen.getByLabelText("Code from the Companion window"), "49152-wrong");
    await userEvent.click(screen.getByRole("button", { name: "Pair the Companion" }));
    expect(await screen.findByTestId("companion-problem")).toHaveTextContent("did not accept");
    expect(changed).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Pair the Companion" })).toBeInTheDocument();
  });

  it("outdated says Update the Companion with the link; ready can be forgotten", async () => {
    const { unmount } = render(<CompanionCard companion={companion("outdated", { version: "0.0.9" })} onChanged={() => {}} />);
    expect(screen.getByTestId("companion-install")).toHaveTextContent("Update the Companion");
    expect(screen.queryByRole("button", { name: "Pair the Companion" })).toBeNull();
    unmount();
    vi.mocked(api.forgetProPresenterCompanion).mockResolvedValue({ paired: false });
    const changed = vi.fn();
    render(<CompanionCard companion={companion("ready", { version: "0.1.0" })} onChanged={changed} />);
    expect(screen.getByTestId("companion-state")).toHaveTextContent("StagePilot Companion 0.1.0 is ready.");
    expect(screen.queryByTestId("companion-fallback")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Forget the Companion" }));
    expect(api.forgetProPresenterCompanion).toHaveBeenCalled();
    expect(changed).toHaveBeenCalled();
  });
});

describe("the Presenter Link block with the Companion", () => {
  it.each([
    ["not_installed", "The Companion is not installed", "Needs the Companion"],
    ["not_answering", "The Companion is not running", "Needs the Companion"],
    ["needs_pairing", "The Companion needs pairing", "Needs the Companion"],
    ["outdated", "Update the Companion", "Update the Companion"],
    ["needs_access", "The Companion needs permission", "Needs the Companion"],
  ] as const)("%s: the line and the pill say it in plain words", (state, words, pill) => {
    block(state);
    expect(screen.getByTestId("propresenter-link-status")).toHaveTextContent(`Presenter Link: ${words}`);
    expect(screen.getByTestId("propresenter-link-pill")).toHaveTextContent(`Presenter Link: ${pill}`);
  });

  it("ready: the Link is as it is on any Mac and nothing asks for the Companion", () => {
    render(<ProPresenterLinkBlock link={linkController(localStatus({ companion: companion("ready", { version: "0.1.0" }) }))} propresenter={presentation()} />);
    expect(screen.getByTestId("propresenter-link-status")).toHaveTextContent("Presenter Link: Ready, on this computer.");
  });

  it("the direct-download edition has no Companion in its status and shows no card", () => {
    render(<ProPresenterLinkBlock link={linkController(localStatus())} propresenter={presentation()} />);
    expect(screen.queryByTestId("companion-card")).toBeNull();
  });
});
