import { fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../api", async (original) => ({ ...(await original<typeof import("../api")>()), getCountdownChoice: vi.fn(), setCountdownChoice: vi.fn() }));

import { getCountdownChoice, setCountdownChoice } from "../api";
import { useCountdownChoice, type CountdownChoiceController } from "../hooks/useCountdownChoice";
import { presenterApi } from "../gallery/fixtures";
import { ProPresenterSetupPanel } from "./ProPresenterSetupPanel";

const LABEL = "Keep the countdown running after a song ends";
const draw = (countdown?: Partial<CountdownChoiceController>) => render(
  <ProPresenterSetupPanel countdown={countdown && { keepCounting: true, error: null, pending: false, setKeepCounting: vi.fn(), ...countdown }} error={null} message={null} onRefreshTimers={vi.fn()} onSave={vi.fn()} onTest={vi.fn()} pendingOperation={null} propresenter={presenterApi()} />,
);

describe("the countdown after a song", () => {
  beforeEach(() => vi.resetAllMocks());

  it("is a switch on the Presentation page that is saved at once, not with the page", () => {
    const setKeepCounting = vi.fn();
    draw({ setKeepCounting });
    const choice = screen.getByRole("switch", { name: LABEL });
    expect(choice).toBeChecked();
    fireEvent.click(choice);
    expect(setKeepCounting).toHaveBeenCalledWith(false);
  });

  it("cannot be pressed before StagePilot has answered, and says why a save failed", () => {
    draw({ keepCounting: null, error: "The countdown setting could not be read." });
    expect(screen.getByRole("switch", { name: LABEL })).toBeDisabled();
    expect(screen.getByRole("alert")).toHaveTextContent("could not be read");
  });

  it("is read when the page opens and shows what StagePilot saved", async () => {
    vi.mocked(getCountdownChoice).mockResolvedValue({ keep_counting: true });
    vi.mocked(setCountdownChoice).mockResolvedValue({ keep_counting: false });
    const { result, rerender } = renderHook(({ open }) => useCountdownChoice(true, open), { initialProps: { open: false } });
    expect(getCountdownChoice).not.toHaveBeenCalled();
    rerender({ open: true });
    await waitFor(() => expect(result.current.keepCounting).toBe(true));
    result.current.setKeepCounting(false);
    await waitFor(() => expect(result.current.keepCounting).toBe(false));
    expect(setCountdownChoice).toHaveBeenCalledWith(false);
  });
});
