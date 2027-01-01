import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { configureGlidingLyrics, getGlidingLyrics, saveGlidingLyrics, type GlidingStatus } from "../api";
import { GlidingLyricsSection } from "./GlidingLyricsSection";

vi.mock("../api", () => ({
  configureGlidingLyrics: vi.fn(), getGlidingLyrics: vi.fn(), saveGlidingLyrics: vi.fn(),
}));

const initial: GlidingStatus = {
  available: true, installed: false, running: false, starting: false, restoring: false, update: false,
  options: { enabled: false, seconds: 1, screens: [] }, status: "Not set up.", original: null,
  layouts: [{ id: "normal", name: "Original", unavailable: null }, { id: "notes", name: "Notes", unavailable: "No current-text box." }],
  screens: [],
};

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(getGlidingLyrics).mockResolvedValue(initial);
});

describe("Stage Screen Animated Movement", () => {
  it("shows the platform reason and no unusable controls", async () => {
    vi.mocked(getGlidingLyrics).mockResolvedValue({ ...initial, available: false, status: "On a Mac with ProPresenter on the same computer" });
    render(<GlidingLyricsSection playing={false} />);
    expect(await screen.findByText(/On a Mac/)).toBeInTheDocument();
    expect(screen.queryByRole("slider")).not.toBeInTheDocument();
  });

  it("refuses notes-only and confirms the restart for a suitable layout", async () => {
    vi.mocked(configureGlidingLyrics).mockResolvedValue({ ...initial, installed: true, original: "normal", status: "Ready. Stage Screen Animated Movement is off." });
    render(<GlidingLyricsSection playing={false} />);
    const layout = await screen.findByLabelText("Stage layout");
    fireEvent.change(layout, { target: { value: "notes" } });
    expect(screen.getByText("No current-text box.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Set up" })).toBeDisabled();
    fireEvent.change(layout, { target: { value: "normal" } });
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));
    expect(configureGlidingLyrics).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(configureGlidingLyrics).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith("normal");
    expect(await screen.findByText("Ready. Stage Screen Animated Movement is off.")).toBeInTheDocument();
  });

  it("offers the screens again when one was added or a chosen one is gone, and says what Remove loses", async () => {
    const installed = { ...initial, installed: true, original: "normal", status: "Stage Screen Animated Movement is off.", screens: [{ id: "new", name: "New", eligible: true }], options: { enabled: false, seconds: 1, screens: ["gone"] } };
    vi.mocked(getGlidingLyrics).mockResolvedValue(installed);
    vi.mocked(saveGlidingLyrics).mockImplementation(async (change) => ({ ...installed, options: { ...installed.options, ...change } }));
    render(<GlidingLyricsSection playing={false} />);
    const choice = await screen.findByRole("switch", { name: "New" });
    const toggle = screen.getByRole("switch", { name: "Stage Screen Animated Movement" });
    expect(toggle).toBeDisabled();
    fireEvent.click(choice);
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: ["new"] });
    await waitFor(() => expect(toggle).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(screen.getByText(/Changes you made to the “\(animated\)” stage layout are lost/)).toBeInTheDocument();
  });

  it("saves the changed option immediately without re-arming a fallen-back layout", async () => {
    const installed = { ...initial, installed: true, original: "normal", status: "The picture helper stopped.", screens: [{ id: "stage", name: "Stage", eligible: true }, { id: "side", name: "Side", eligible: false }] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(installed);
    vi.mocked(saveGlidingLyrics).mockImplementation(async (change) => ({ ...installed, options: { ...installed.options, ...change } }));
    render(<GlidingLyricsSection playing={false} />);
    const slider = await screen.findByRole("slider");
    expect(slider).toHaveAttribute("min", "0.5");
    expect(slider).toHaveAttribute("max", "5");
    expect(slider).toHaveAttribute("step", "0.1");
    expect(screen.getByRole("switch", { name: "Side" })).toBeDisabled();
    fireEvent.change(slider, { target: { value: "2.2" } });
    expect(saveGlidingLyrics).toHaveBeenCalledWith({ seconds: 2.2 });
    const stage = screen.getByRole("switch", { name: "Stage" });
    await waitFor(() => expect(stage).toBeEnabled());
    fireEvent.click(stage);
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: ["stage"] });
    const toggle = screen.getByRole("switch", { name: "Stage Screen Animated Movement" });
    await waitFor(() => expect(toggle).toBeEnabled());
    fireEvent.click(toggle);
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ enabled: true });
  });
});
