import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ importer: vi.fn(), isTauri: vi.fn(() => true) }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(), isTauri: mocks.isTauri }));
vi.mock("../desktop", async () => ({
  ...(await vi.importActual<object>("../desktop")),
  importDirectSettings: mocks.importer,
}));

import { IMPORT_SETTINGS, ImportDirectSettings } from "./ImportDirectSettings";

describe("Import settings from the direct-download StagePilot", () => {
  beforeEach(() => {
    mocks.importer.mockReset();
    mocks.isTauri.mockReturnValue(true);
  });
  afterEach(() => vi.unstubAllEnvs());

  it("is not there in the direct-download edition or in a browser", () => {
    expect(render(<ImportDirectSettings />).container).toBeEmptyDOMElement();
    vi.stubEnv("VITE_STAGEPILOT_EDITION", "mas");
    mocks.isTauri.mockReturnValue(false);
    expect(render(<ImportDirectSettings />).container).toBeEmptyDOMElement();
  });

  it("reads nothing until the button is pressed, then imports what the person chose and reloads", async () => {
    vi.stubEnv("VITE_STAGEPILOT_EDITION", "mas");
    const reload = vi.fn();
    mocks.importer.mockResolvedValue({ copied: ["settings.json", "playback-pairs.json"], backup: null });
    render(<ImportDirectSettings reload={reload} />);
    expect(mocks.importer).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: IMPORT_SETTINGS }));
    await waitFor(() => expect(screen.getByTestId("import-direct-message")).toHaveTextContent("Imported settings.json, playback-pairs.json."));
    expect(mocks.importer).toHaveBeenCalledWith(false);
    expect(screen.getByTestId("import-direct-message")).toHaveTextContent("Passwords and keys are not copied");
    await waitFor(() => expect(reload).toHaveBeenCalledTimes(1), { timeout: 3000 });
  });

  it("can choose settings.json itself", async () => {
    vi.stubEnv("VITE_STAGEPILOT_EDITION", "mas");
    mocks.importer.mockResolvedValue(null);
    render(<ImportDirectSettings reload={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Choose settings.json instead" }));
    await waitFor(() => expect(mocks.importer).toHaveBeenCalledWith(true));
    expect(screen.queryByTestId("import-direct-message")).toBeNull();
  });

  it("shows the reason in the shell's own words when the import is refused", async () => {
    vi.stubEnv("VITE_STAGEPILOT_EDITION", "mas");
    const reload = vi.fn();
    mocks.importer.mockRejectedValue("StagePilot did not find settings.json there.");
    render(<ImportDirectSettings reload={reload} />);
    fireEvent.click(screen.getByRole("button", { name: IMPORT_SETTINGS }));
    expect(await screen.findByTestId("import-direct-message")).toHaveTextContent("StagePilot did not find settings.json there.");
    expect(reload).not.toHaveBeenCalled();
  });
});
