import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { configureGlidingLyrics, getGlidingLyrics, saveGlidingLyrics, type GlidingStatus } from "../api";
import { GlidingLyricsSection } from "./GlidingLyricsSection";

vi.mock("../api", () => ({
  configureGlidingLyrics: vi.fn(), getGlidingLyrics: vi.fn(), saveGlidingLyrics: vi.fn(),
}));

const initial: GlidingStatus = {
  available: true, installed: false, running: false, starting: false, restoring: false, update: false, changed: false,
  options: { enabled: false, seconds: 1, screens: [] }, status: "Not set up.", originals: [], away: [],
  layouts: [{ id: "normal", name: "Original", unavailable: null }, { id: "notes", name: "Notes", unavailable: "No current-text box." }],
  screens: [{ id: "stage", name: "Stage", layout: "other", set_up: null, state: "regular", note: null }],
};
const screenOf = (id: string, name: string, layout = "normal", state: GlidingStatus["screens"][number]["state"] = "regular", note: string | null = null, set_up: string | null = layout) => ({ id, name, layout, set_up, state, note });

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
    vi.mocked(configureGlidingLyrics).mockResolvedValue({ ...initial, installed: true, originals: ["normal"], status: "Ready. Stage Screen Animated Movement is off." });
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
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["normal"]);
    expect(await screen.findByText("Ready. Stage Screen Animated Movement is off.")).toBeInTheDocument();
  });

  it("sets up two screens with a layout each, without a screen choice, and can leave one out", async () => {
    const two = { ...initial, screens: [screenOf("band", "Band"), screenOf("choir", "Choir", "side")], layouts: [...initial.layouts, { id: "side", name: "Side", unavailable: null }] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(two);
    vi.mocked(configureGlidingLyrics).mockResolvedValue(two);
    vi.mocked(saveGlidingLyrics).mockImplementation(async (change) => ({ ...two, options: { ...two.options, ...change } }));
    render(<GlidingLyricsSection playing={false} />);
    expect(await screen.findByLabelText("Layout on Band")).toHaveValue("normal");
    expect(screen.getByLabelText("Layout on Choir")).toHaveValue("side");
    expect(screen.queryByLabelText("First animated screen")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["normal", "side"]);
    await waitFor(() => expect(screen.getByLabelText("Layout on Choir")).toBeEnabled());
    fireEvent.change(screen.getByLabelText("Layout on Choir"), { target: { value: "leave" } });
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: ["band"] });
    await waitFor(() => expect(screen.getByLabelText("Layout on Choir")).toHaveValue("leave"));
    await waitFor(() => expect(screen.getByLabelText("Layout on Choir")).toBeEnabled());
    fireEvent.change(screen.getByLabelText("Layout on Choir"), { target: { value: "normal" } });
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: [] });
  });

  it("asks which two of more than two screens, and says what Remove loses", async () => {
    const many = { ...initial, installed: true, originals: ["normal"], status: "off", screens: [screenOf("a", "A"), screenOf("b", "B"), screenOf("c", "C")], options: { enabled: false, seconds: 1, screens: ["gone"] } };
    let now: GlidingStatus = many;
    vi.mocked(getGlidingLyrics).mockImplementation(async () => now);
    vi.mocked(saveGlidingLyrics).mockImplementation(async (change) => (now = { ...now, options: { ...now.options, ...change } }));
    render(<GlidingLyricsSection playing={false} />);
    const first = await screen.findByLabelText("First animated screen");
    const second = screen.getByLabelText("Second animated screen");
    const toggle = screen.getByRole("switch", { name: "Stage Screen Animated Movement" });
    expect(toggle).toBeDisabled();
    expect(second).toBeDisabled();
    fireEvent.change(first, { target: { value: "c" } });
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: ["c"] });
    await waitFor(() => expect(second).toBeEnabled());
    fireEvent.change(second, { target: { value: "a" } });
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: ["c", "a"] });
    await waitFor(() => expect(first).toBeEnabled());
    fireEvent.change(first, { target: { value: "a" } });
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ screens: ["a", "c"] });
    await waitFor(() => expect(toggle).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(screen.getByText(/Changes you made to the “\(animated\)” stage layout are lost/)).toBeInTheDocument();
  });

  it("says for each screen whether it is animated or why not", async () => {
    vi.mocked(getGlidingLyrics).mockResolvedValue({ ...initial, installed: true, running: true, originals: ["normal"], options: { enabled: true, seconds: 1, screens: [] }, screens: [screenOf("band", "Band", "x", "on"), screenOf("choir", "Choir", "normal", "regular", "The picture helper stopped.")] });
    render(<GlidingLyricsSection playing={false} />);
    expect(await screen.findByText("Band: Animated")).toBeInTheDocument();
    expect(screen.getByText("Choir: Regular layout. The picture helper stopped.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Layout on Band")).not.toBeInTheDocument();
  });

  it("replaces the layout of this screen, not the one of a screen that is not connected", async () => {
    const layouts = [...initial.layouts, ...["side", "notes", "new"].map((id) => ({ id, name: id, unavailable: null }))];
    const now = { ...initial, installed: true, originals: ["normal", "side"], status: "off", screens: [screenOf("choir", "Choir", "notes", "regular", null, "side")], layouts };
    vi.mocked(getGlidingLyrics).mockResolvedValue(now);
    vi.mocked(configureGlidingLyrics).mockResolvedValue(now);
    render(<GlidingLyricsSection playing={false} />);
    const select = await screen.findByLabelText("Stage layout");
    expect(select).toHaveValue("side");
    fireEvent.change(select, { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["new", "normal"]);
  });

  it("sets up what was on the page when it was asked for, also when a screen goes away after that", async () => {
    const layouts = [...initial.layouts, { id: "side", name: "Side", unavailable: null }];
    const two = { ...initial, installed: true, originals: ["normal", "side"], status: "off", screens: [screenOf("band", "Band"), screenOf("choir", "Choir", "side")], layouts };
    let now: GlidingStatus = two;
    vi.mocked(getGlidingLyrics).mockImplementation(async () => now);
    vi.mocked(configureGlidingLyrics).mockImplementation(async () => now);
    render(<GlidingLyricsSection playing={false} />);
    fireEvent.change(await screen.findByLabelText("Layout on Choir"), { target: { value: "normal" } });
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    now = { ...two, screens: [two.screens[0]!] };
    await waitFor(() => expect(screen.queryByLabelText("Layout on Choir")).not.toBeInTheDocument(), { timeout: 3000 });
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["normal"]);
  });

  it("shows Update only when there is something to update", async () => {
    const ready = { ...initial, installed: true, originals: ["normal"], status: "off", screens: [screenOf("stage", "Stage")] };
    let now: GlidingStatus = ready;
    vi.mocked(getGlidingLyrics).mockImplementation(async () => now);
    vi.mocked(configureGlidingLyrics).mockImplementation(async () => (now = ready));
    render(<GlidingLyricsSection playing={false} />);
    const toggle = await screen.findByRole("switch", { name: "Stage Screen Animated Movement" });
    expect(toggle).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Update" })).not.toBeInTheDocument();
    now = { ...ready, update: true, changed: true };
    fireEvent.click(await screen.findByRole("button", { name: "Update" }, { timeout: 3000 }));
    expect(toggle).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["normal"]);
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(screen.queryByRole("button", { name: "Update" })).not.toBeInTheDocument();
  });

  it("turns on the other screen without a question when only one layout was changed", async () => {
    const half = { ...initial, installed: true, changed: true, originals: ["normal", "side"], screens: [screenOf("band", "Band"), screenOf("choir", "Choir", "side")], layouts: [...initial.layouts, { id: "side", name: "Side", unavailable: null }] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(half);
    vi.mocked(saveGlidingLyrics).mockResolvedValue({ ...half, options: { ...half.options, enabled: true } });
    render(<GlidingLyricsSection playing={false} />);
    fireEvent.click(await screen.findByRole("switch", { name: "Stage Screen Animated Movement" }));
    expect(saveGlidingLyrics).toHaveBeenCalledWith({ enabled: true });
    expect(configureGlidingLyrics).not.toHaveBeenCalled();
  });

  it.each(["normal", "side"])("keeps the layout of a screen that is left out (%s is replaced)", async (replaced) => {
    const now = { ...initial, installed: true, originals: ["normal", "side"], options: { ...initial.options, screens: ["choir"] }, screens: [screenOf("band", "Band"), screenOf("choir", "Choir", "normal", "regular", null, replaced)], layouts: [...initial.layouts, ...["side", "new"].map((id) => ({ id, name: id, unavailable: null }))] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(now);
    vi.mocked(configureGlidingLyrics).mockResolvedValue(now);
    render(<GlidingLyricsSection playing={false} />);
    fireEvent.change(await screen.findByLabelText("Layout on Choir"), { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["new", replaced === "side" ? "normal" : "side"]);
  });

  it("keeps a layout that a screen which is not connected shares with this one", async () => {
    const now = { ...initial, installed: true, originals: ["normal"], away: ["normal"], screens: [screenOf("band", "Band")], layouts: [...initial.layouts, { id: "new", name: "New", unavailable: null }] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(now);
    vi.mocked(configureGlidingLyrics).mockResolvedValue(now);
    render(<GlidingLyricsSection playing={false} />);
    fireEvent.change(await screen.findByLabelText("Stage layout"), { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["new", "normal"]);
  });

  it("can always be turned off, also while one screen is still on its way back", async () => {
    const on = { ...initial, installed: true, running: true, restoring: true, originals: ["normal"], options: { enabled: true, seconds: 1, screens: [] }, screens: [screenOf("band", "Band", "x", "on"), screenOf("choir", "Choir", "x", "restoring")] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(on);
    vi.mocked(saveGlidingLyrics).mockResolvedValue({ ...on, options: { ...on.options, enabled: false } });
    render(<GlidingLyricsSection playing={false} />);
    const toggle = await screen.findByRole("switch", { name: "Stage Screen Animated Movement" });
    expect(toggle).toBeEnabled();
    fireEvent.click(toggle);
    expect(saveGlidingLyrics).toHaveBeenCalledWith({ enabled: false });
  });

  it("keeps a layout set up whose screen is not connected, unless another one is picked for both", async () => {
    const one = { ...initial, installed: true, originals: ["normal", "side"], status: "off", screens: [screenOf("band", "Band")], layouts: [...initial.layouts, { id: "side", name: "Side", unavailable: null }, { id: "new", name: "New", unavailable: null }] };
    vi.mocked(getGlidingLyrics).mockResolvedValue(one);
    vi.mocked(configureGlidingLyrics).mockResolvedValue(one);
    render(<GlidingLyricsSection playing={false} />);
    fireEvent.change(await screen.findByLabelText("Stage layout"), { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    fireEvent.click(screen.getByRole("button", { name: "Restart ProPresenter" }));
    expect(configureGlidingLyrics).toHaveBeenCalledWith(["new", "side"]);
  });

  it("saves the changed option immediately without re-arming a fallen-back layout", async () => {
    const installed = { ...initial, installed: true, originals: ["normal"], status: "The picture helper stopped." };
    vi.mocked(getGlidingLyrics).mockResolvedValue(installed);
    vi.mocked(saveGlidingLyrics).mockImplementation(async (change) => ({ ...installed, options: { ...installed.options, ...change } }));
    render(<GlidingLyricsSection playing={false} />);
    const slider = await screen.findByRole("slider");
    expect(slider).toHaveAttribute("min", "0.5");
    expect(slider).toHaveAttribute("max", "5");
    expect(slider).toHaveAttribute("step", "0.1");
    fireEvent.change(slider, { target: { value: "2.2" } });
    expect(saveGlidingLyrics).toHaveBeenCalledWith({ seconds: 2.2 });
    const toggle = screen.getByRole("switch", { name: "Stage Screen Animated Movement" });
    await waitFor(() => expect(toggle).toBeEnabled());
    fireEvent.click(toggle);
    expect(saveGlidingLyrics).toHaveBeenLastCalledWith({ enabled: true });
  });
});
